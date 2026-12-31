//! Low-level POSIX `SOCK_STREAM` `SCM_RIGHTS` framing and peer-UID verification.
//!
//! All `unsafe` FFI calls for `alan-sysfs` are isolated exclusively inside this module.

#![allow(
    unsafe_code,
    reason = "POSIX sendmsg/recvmsg SCM_RIGHTS ancillary file descriptors and SO_PEERCRED/getpeereid verification"
)]

use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::ptr::copy_nonoverlapping;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::io::Interest;
use tokio::net::UnixStream;

use crate::surface_bridge::{
    MAX_SURFACE_BRIDGE_FDS, MAX_SURFACE_BRIDGE_MSG_BYTES, PeerCredentials, SurfaceBridgeError,
};

/// Control buffer capacity in bytes: comfortably holds `CMSG_SPACE((MAX_FDS + 2) * size_of::<RawFd>())`
/// on both 64-bit Linux and macOS.
const CMSG_BUF_LEN: usize = 256;

#[repr(C)]
union CmsgBuf {
    _align: libc::cmsghdr,
    buf: [u8; CMSG_BUF_LEN],
}

impl CmsgBuf {
    fn zeroed() -> Self {
        Self {
            buf: [0u8; CMSG_BUF_LEN],
        }
    }
}

/// Return the current process effective UID.
pub(crate) fn current_effective_uid() -> u32 {
    // SAFETY: `geteuid()` has no preconditions and is always safe to call.
    unsafe { libc::geteuid() }
}

/// Query kernel-attested peer credentials for a connected Unix stream socket.
pub(crate) fn peer_credentials(fd: RawFd) -> Result<PeerCredentials, SurfaceBridgeError> {
    #[cfg(target_os = "linux")]
    {
        let mut cred: libc::ucred =
            // SAFETY: `libc::ucred` is a plain C struct of integer fields.
            unsafe { zeroed() };
        let mut len = size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `cred` is valid writable storage of `len` bytes for `SO_PEERCRED`.
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast::<libc::c_void>(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(SurfaceBridgeError::Io(io::Error::last_os_error()));
        }
        if (len as usize) != size_of::<libc::ucred>() {
            return Err(SurfaceBridgeError::Io(io::Error::other(
                "unexpected SO_PEERCRED payload length",
            )));
        }
        let pid = u32::try_from(cred.pid).ok().filter(|&p| p > 0);
        Ok(PeerCredentials {
            uid: cred.uid,
            gid: cred.gid,
            pid,
        })
    }

    #[cfg(target_os = "macos")]
    {
        let mut euid: libc::uid_t = 0;
        let mut egid: libc::gid_t = 0;
        // SAFETY: `euid` and `egid` are valid writable pointers for `getpeereid`.
        let rc = unsafe { libc::getpeereid(fd, &mut euid, &mut egid) };
        if rc != 0 {
            return Err(SurfaceBridgeError::Io(io::Error::last_os_error()));
        }
        Ok(PeerCredentials {
            uid: euid,
            gid: egid,
            pid: None,
        })
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = fd;
        Err(SurfaceBridgeError::Io(io::Error::new(
            io::ErrorKind::Unsupported,
            "peer UID verification is unsupported on this Unix target",
        )))
    }
}

/// Verify that the connected peer's UID matches `expected_uid` (fail-closed).
pub(crate) fn verify_peer_uid(
    fd: RawFd,
    expected_uid: u32,
) -> Result<PeerCredentials, SurfaceBridgeError> {
    let creds = peer_credentials(fd)?;
    if creds.uid != expected_uid {
        return Err(SurfaceBridgeError::PeerUidMismatch {
            expected: expected_uid,
            actual: creds.uid,
        });
    }
    Ok(creds)
}

/// Ensure `FD_CLOEXEC` is set on `fd`.
fn set_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fcntl(F_GETFD)` and `fcntl(F_SETFD)` on an owned open fd have no memory hazards.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if (flags & libc::FD_CLOEXEC) == 0
            && libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) < 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Inspect whether `FD_CLOEXEC` is set on `fd` (used by tests to verify close-on-exec).
#[cfg(test)]
pub(crate) fn is_cloexec(fd: RawFd) -> io::Result<bool> {
    // SAFETY: `fcntl(F_GETFD)` on a valid open fd has no memory hazards.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((flags & libc::FD_CLOEXEC) != 0)
}

/// Perform a single non-blocking `sendmsg` of `data` with optional `SCM_RIGHTS` fds.
fn sendmsg_once(fd: RawFd, data: &[u8], fds: &[BorrowedFd<'_>]) -> io::Result<usize> {
    if fds.len() > MAX_SURFACE_BRIDGE_FDS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many ancillary file descriptors",
        ));
    }

    let mut iov = libc::iovec {
        iov_base: data.as_ptr() as *mut libc::c_void,
        iov_len: data.len(),
    };
    // SAFETY: `libc::msghdr` is a plain C struct; zeroing initializes any platform padding fields.
    let mut msg: libc::msghdr = unsafe { zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;

    let mut cmsg_buf = CmsgBuf::zeroed();
    if !fds.is_empty() {
        let fds_bytes = fds.len() * size_of::<RawFd>();
        // SAFETY: `CMSG_SPACE` and `CMSG_LEN` are pure size calculations.
        let space = unsafe { libc::CMSG_SPACE(fds_bytes as libc::c_uint) } as usize;
        if space > CMSG_BUF_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "SCM_RIGHTS control buffer overflow",
            ));
        }

        // SAFETY: `cmsg_buf` is aligned for `libc::cmsghdr` and has `space <= CMSG_BUF_LEN` bytes.
        unsafe {
            msg.msg_control = cmsg_buf.buf.as_mut_ptr().cast::<libc::c_void>();
            msg.msg_controllen = space as _;
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            if cmsg.is_null() {
                return Err(io::Error::other("CMSG_FIRSTHDR returned null"));
            }
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(fds_bytes as libc::c_uint) as _;

            let raw_fds: Vec<RawFd> = fds.iter().map(AsRawFd::as_raw_fd).collect();
            let dst = libc::CMSG_DATA(cmsg);
            copy_nonoverlapping(raw_fds.as_ptr().cast::<u8>(), dst, fds_bytes);
        }
    }

    #[cfg(target_os = "linux")]
    let flags = libc::MSG_NOSIGNAL;
    #[cfg(not(target_os = "linux"))]
    let flags = 0;

    loop {
        // SAFETY: `msg` points to valid `iov` and `cmsg_buf` for the duration of `sendmsg`.
        let n = unsafe { libc::sendmsg(fd, &msg, flags) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        return Ok(n as usize);
    }
}

/// Perform a single non-blocking `recvmsg` into `buf`, wrapping any received `SCM_RIGHTS` fds
/// immediately into [`OwnedFd`] (with `FD_CLOEXEC`) so zero fds can leak on error paths.
fn recvmsg_once(
    fd: RawFd,
    buf: &mut [u8],
    received_fds: &mut Vec<OwnedFd>,
) -> Result<usize, SurfaceBridgeError> {
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr().cast::<libc::c_void>(),
        iov_len: buf.len(),
    };
    let mut cmsg_buf = CmsgBuf::zeroed();
    // SAFETY: `libc::msghdr` is a plain C struct; zeroing initializes any platform padding fields.
    let mut msg: libc::msghdr = unsafe { zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    // SAFETY: `cmsg_buf` is aligned for `libc::cmsghdr` and has `CMSG_BUF_LEN` bytes.
    msg.msg_control = unsafe { cmsg_buf.buf.as_mut_ptr().cast::<libc::c_void>() };
    msg.msg_controllen = CMSG_BUF_LEN as _;

    #[cfg(target_os = "linux")]
    let flags = libc::MSG_CMSG_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let flags = 0;

    let n = loop {
        // SAFETY: `msg` points to valid `iov` and `cmsg_buf` for the duration of `recvmsg`.
        let rc = unsafe { libc::recvmsg(fd, &mut msg, flags) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(SurfaceBridgeError::Io(err));
        }
        break rc as usize;
    };

    // Always extract and wrap EVERY received raw fd into `OwnedFd` BEFORE checking
    // `MSG_CTRUNC` or count limits so no fd ever leaks into the process table.
    let mut cloexec_err: Option<io::Error> = None;
    // SAFETY: `msg` was populated by the kernel via `recvmsg`; `CMSG_FIRSTHDR`/`CMSG_NXTHDR`
    // walk valid control headers inside `cmsg_buf`.
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let data_ptr = libc::CMSG_DATA(cmsg);
                let header_len = libc::CMSG_LEN(0) as usize;
                let total_len = (*cmsg).cmsg_len as usize;
                if total_len > header_len {
                    let fd_count = (total_len - header_len) / size_of::<RawFd>();
                    for idx in 0..fd_count {
                        let mut raw_fd: RawFd = -1;
                        copy_nonoverlapping(
                            data_ptr.add(idx * size_of::<RawFd>()),
                            (&mut raw_fd as *mut RawFd).cast::<u8>(),
                            size_of::<RawFd>(),
                        );
                        if raw_fd >= 0 {
                            let owned = OwnedFd::from_raw_fd(raw_fd);
                            if let Err(err) = set_cloexec(owned.as_raw_fd()) {
                                cloexec_err = Some(err);
                            }
                            received_fds.push(owned);
                        }
                    }
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }

    if let Some(err) = cloexec_err {
        return Err(SurfaceBridgeError::Io(err));
    }
    if (msg.msg_flags & libc::MSG_CTRUNC) != 0 {
        return Err(SurfaceBridgeError::ControlTruncated);
    }
    if received_fds.len() > MAX_SURFACE_BRIDGE_FDS {
        return Err(SurfaceBridgeError::TooManyFds {
            count: received_fds.len(),
            max: MAX_SURFACE_BRIDGE_FDS,
        });
    }
    Ok(n)
}

/// Attempt to acquire a non-blocking exclusive `flock` on `fd`.
///
/// Returns `Ok(true)` if the lock was acquired, `Ok(false)` if another live process holds it.
pub(crate) fn try_lock_exclusive_nonblocking(fd: RawFd) -> io::Result<bool> {
    loop {
        // SAFETY: `flock` on an open file descriptor has no memory safety hazards.
        let rc = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if err.kind() == io::ErrorKind::WouldBlock {
            return Ok(false);
        }
        return Err(err);
    }
}

/// RAII guard that poisons an [`AtomicBool`] if dropped while armed (e.g. mid-frame cancellation).
struct PoisonGuard<'a> {
    flag: &'a AtomicBool,
    armed: bool,
}

impl<'a> PoisonGuard<'a> {
    const fn unarmed(flag: &'a AtomicBool) -> Self {
        Self { flag, armed: false }
    }

    fn arm(&mut self) {
        self.armed = true;
    }

    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for PoisonGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.flag.store(true, Ordering::Release);
        }
    }
}

/// Send a 4-byte length-prefixed payload with `0..=MAX_SURFACE_BRIDGE_FDS` ancillary fds.
///
/// Poisons `send_poisoned` if cancelled or interrupted after writing at least one byte so
/// subsequent calls fail closed instead of interleaving a corrupted frame.
pub(crate) async fn send_framed_with_fds(
    stream: &UnixStream,
    payload: &[u8],
    fds: &[BorrowedFd<'_>],
    send_poisoned: &AtomicBool,
) -> Result<(), SurfaceBridgeError> {
    if payload.is_empty() {
        return Err(SurfaceBridgeError::EmptyFrame);
    }
    if payload.len() > MAX_SURFACE_BRIDGE_MSG_BYTES {
        return Err(SurfaceBridgeError::FrameTooLarge {
            len: payload.len(),
            max: MAX_SURFACE_BRIDGE_MSG_BYTES,
        });
    }
    if fds.len() > MAX_SURFACE_BRIDGE_FDS {
        return Err(SurfaceBridgeError::TooManyFds {
            count: fds.len(),
            max: MAX_SURFACE_BRIDGE_FDS,
        });
    }

    let len_u32 = u32::try_from(payload.len()).map_err(|_| SurfaceBridgeError::FrameTooLarge {
        len: payload.len(),
        max: MAX_SURFACE_BRIDGE_MSG_BYTES,
    })?;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&len_u32.to_be_bytes());
    frame.extend_from_slice(payload);

    let mut written = 0usize;
    let mut fds_sent = false;
    let mut poison = PoisonGuard::unarmed(send_poisoned);
    while written < frame.len() {
        stream.writable().await?;
        let chunk = &frame[written..];
        let attached = if fds_sent { &[][..] } else { fds };
        match stream.try_io(Interest::WRITABLE, || {
            sendmsg_once(stream.as_raw_fd(), chunk, attached)
        }) {
            Ok(0) => {
                return Err(SurfaceBridgeError::Io(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "surface bridge socket wrote 0 bytes",
                )));
            }
            Ok(n) => {
                poison.arm();
                written += n;
                fds_sent = true;
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(err) => return Err(SurfaceBridgeError::Io(err)),
        }
    }
    poison.disarm();
    Ok(())
}

/// Receive one 4-byte length-prefixed payload plus any `SCM_RIGHTS` [`OwnedFd`]s.
///
/// Remains cancellation-safe while idle before the first byte of a frame arrives, and poisons
/// `recv_poisoned` if cancelled or failed after consuming any bytes/fds of a frame.
pub(crate) async fn recv_framed_with_fds(
    stream: &UnixStream,
    recv_poisoned: &AtomicBool,
) -> Result<(Vec<u8>, Vec<OwnedFd>), SurfaceBridgeError> {
    let mut header = [0u8; 4];
    let mut header_read = 0usize;
    let mut fds = Vec::new();
    let mut poison = PoisonGuard::unarmed(recv_poisoned);

    while header_read < header.len() {
        stream.readable().await?;
        let mut inner_err: Option<SurfaceBridgeError> = None;
        let result = stream.try_io(Interest::READABLE, || {
            match recvmsg_once(stream.as_raw_fd(), &mut header[header_read..], &mut fds) {
                Ok(n) => Ok(n),
                Err(SurfaceBridgeError::Io(err)) => Err(err),
                Err(other) => {
                    inner_err = Some(other);
                    Err(io::Error::other("surface bridge recvmsg error"))
                }
            }
        });
        if !fds.is_empty() {
            poison.arm();
        }
        if let Some(err) = inner_err {
            return Err(err);
        }
        match result {
            Ok(0) if header_read == 0 => return Err(SurfaceBridgeError::Closed),
            Ok(0) => {
                return Err(SurfaceBridgeError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unexpected EOF reading surface bridge frame header",
                )));
            }
            Ok(n) => {
                poison.arm();
                header_read += n;
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(err) => return Err(SurfaceBridgeError::Io(err)),
        }
    }

    let payload_len = u32::from_be_bytes(header) as usize;
    if payload_len == 0 {
        return Err(SurfaceBridgeError::EmptyFrame);
    }
    if payload_len > MAX_SURFACE_BRIDGE_MSG_BYTES {
        return Err(SurfaceBridgeError::FrameTooLarge {
            len: payload_len,
            max: MAX_SURFACE_BRIDGE_MSG_BYTES,
        });
    }

    let mut payload = vec![0u8; payload_len];
    let mut payload_read = 0usize;
    while payload_read < payload_len {
        stream.readable().await?;
        let mut inner_err: Option<SurfaceBridgeError> = None;
        let result = stream.try_io(Interest::READABLE, || {
            match recvmsg_once(stream.as_raw_fd(), &mut payload[payload_read..], &mut fds) {
                Ok(n) => Ok(n),
                Err(SurfaceBridgeError::Io(err)) => Err(err),
                Err(other) => {
                    inner_err = Some(other);
                    Err(io::Error::other("surface bridge recvmsg error"))
                }
            }
        });
        if let Some(err) = inner_err {
            return Err(err);
        }
        match result {
            Ok(0) => {
                return Err(SurfaceBridgeError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unexpected EOF reading surface bridge frame payload",
                )));
            }
            Ok(n) => payload_read += n,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(err) => return Err(SurfaceBridgeError::Io(err)),
        }
    }

    poison.disarm();
    Ok((payload, fds))
}
