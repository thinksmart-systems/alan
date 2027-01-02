//! Safe POSIX `SOCK_STREAM` `SCM_RIGHTS` framing, `flock`, and peer-UID verification.
//!
//! Implemented entirely with safe `rustix` + `tokio` primitives so `alan-ap` preserves
//! `#![deny(unsafe_code)]` with zero `unsafe` blocks.

use std::fs::File;
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use rustix::fs::{FlockOperation, Mode, OFlags};
use rustix::io::{Errno, FdFlags};
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};
use tokio::io::Interest;
use tokio::net::UnixStream;

use crate::surface_bridge::{
    MAX_SURFACE_BRIDGE_FDS, MAX_SURFACE_BRIDGE_MSG_BYTES, PeerCredentials, SurfaceBridgeError,
};

/// Return the current process effective UID.
pub(crate) fn current_effective_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Query kernel-attested peer credentials for a connected Unix stream socket.
pub(crate) fn peer_credentials(stream: &UnixStream) -> Result<PeerCredentials, SurfaceBridgeError> {
    let cred = stream.peer_cred()?;
    let pid = cred
        .pid()
        .and_then(|p| u32::try_from(p).ok())
        .filter(|&p| p > 0);
    Ok(PeerCredentials {
        uid: cred.uid(),
        gid: cred.gid(),
        pid,
    })
}

/// Verify that the connected peer's UID matches `expected_uid` (fail-closed).
pub(crate) fn verify_peer_uid(
    stream: &UnixStream,
    expected_uid: u32,
) -> Result<PeerCredentials, SurfaceBridgeError> {
    let creds = peer_credentials(stream)?;
    if creds.uid != expected_uid {
        return Err(SurfaceBridgeError::PeerUidMismatch {
            expected: expected_uid,
            actual: creds.uid,
        });
    }
    Ok(creds)
}

/// Ensure `FD_CLOEXEC` is set on `fd`.
fn set_cloexec(fd: BorrowedFd<'_>) -> io::Result<()> {
    let flags = rustix::io::fcntl_getfd(fd).map_err(io::Error::from)?;
    if !flags.contains(FdFlags::CLOEXEC) {
        rustix::io::fcntl_setfd(fd, flags | FdFlags::CLOEXEC).map_err(io::Error::from)?;
    }
    Ok(())
}

/// Inspect whether `FD_CLOEXEC` is set on `fd` (used by tests to verify close-on-exec).
#[cfg(test)]
pub(crate) fn is_cloexec(fd: BorrowedFd<'_>) -> io::Result<bool> {
    let flags = rustix::io::fcntl_getfd(fd).map_err(io::Error::from)?;
    Ok(flags.contains(FdFlags::CLOEXEC))
}

/// Open or create a `0600` regular lock file with `O_NOFOLLOW | O_CLOEXEC`.
pub(crate) fn open_lock_file_nofollow(path: &Path) -> io::Result<File> {
    let owned = rustix::fs::open(
        path,
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )
    .map_err(io::Error::from)?;
    Ok(File::from(owned))
}

/// Attempt to acquire a non-blocking exclusive `flock` on `fd`.
///
/// Returns `Ok(true)` if the lock was acquired, `Ok(false)` if another live process holds it.
pub(crate) fn try_lock_exclusive_nonblocking(fd: BorrowedFd<'_>) -> io::Result<bool> {
    loop {
        match rustix::fs::flock(fd, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(true),
            Err(Errno::INTR) => continue,
            Err(err) if err == Errno::WOULDBLOCK || err == Errno::AGAIN => return Ok(false),
            Err(err) => return Err(io::Error::from(err)),
        }
    }
}

/// Perform a single non-blocking `sendmsg` of `data` with optional `SCM_RIGHTS` fds.
fn sendmsg_once(fd: BorrowedFd<'_>, data: &[u8], fds: &[BorrowedFd<'_>]) -> io::Result<usize> {
    if fds.len() > MAX_SURFACE_BRIDGE_FDS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many ancillary file descriptors",
        ));
    }

    let iov = [IoSlice::new(data)];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_SURFACE_BRIDGE_FDS))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() && !control.push(SendAncillaryMessage::ScmRights(fds)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "SCM_RIGHTS control buffer overflow",
        ));
    }

    #[cfg(target_os = "linux")]
    let flags = SendFlags::NOSIGNAL;
    #[cfg(not(target_os = "linux"))]
    let flags = SendFlags::empty();

    loop {
        match rustix::net::sendmsg(fd, &iov, &mut control, flags) {
            Ok(n) => return Ok(n),
            Err(Errno::INTR) => continue,
            Err(err) => return Err(io::Error::from(err)),
        }
    }
}

/// Perform a single non-blocking `recvmsg` into `buf`, wrapping any received `SCM_RIGHTS` fds
/// immediately into [`OwnedFd`] (with `FD_CLOEXEC`) so zero fds can leak on error paths.
fn recvmsg_once(
    fd: BorrowedFd<'_>,
    buf: &mut [u8],
    received_fds: &mut Vec<OwnedFd>,
) -> Result<usize, SurfaceBridgeError> {
    let mut iov = [IoSliceMut::new(buf)];
    // Allocate headroom for `MAX_SURFACE_BRIDGE_FDS + 2` so oversized fd bursts are cleanly
    // caught as `TooManyFds` (or `ControlTruncated` if exceeding the headroom).
    let mut space =
        [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_SURFACE_BRIDGE_FDS + 2))];
    let mut control = RecvAncillaryBuffer::new(&mut space);

    #[cfg(target_os = "linux")]
    let flags = RecvFlags::CMSG_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let flags = RecvFlags::empty();

    let msg = loop {
        match rustix::net::recvmsg(fd, &mut iov, &mut control, flags) {
            Ok(msg) => break msg,
            Err(Errno::INTR) => continue,
            Err(err) => return Err(SurfaceBridgeError::Io(io::Error::from(err))),
        }
    };

    // Drain EVERY received `OwnedFd` BEFORE checking `CTRUNC` or count limits so zero fds can
    // leak into the process descriptor table on error paths.
    let mut cloexec_err: Option<io::Error> = None;
    for cmsg in control.drain() {
        if let RecvAncillaryMessage::ScmRights(fds_iter) = cmsg {
            for owned in fds_iter {
                if let Err(err) = set_cloexec(owned.as_fd()) {
                    cloexec_err = Some(err);
                }
                received_fds.push(owned);
            }
        }
    }

    if let Some(err) = cloexec_err {
        return Err(SurfaceBridgeError::Io(err));
    }
    if msg.flags.contains(ReturnFlags::CTRUNC) {
        return Err(SurfaceBridgeError::ControlTruncated);
    }
    if received_fds.len() > MAX_SURFACE_BRIDGE_FDS {
        return Err(SurfaceBridgeError::TooManyFds {
            count: received_fds.len(),
            max: MAX_SURFACE_BRIDGE_FDS,
        });
    }
    Ok(msg.bytes)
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
            sendmsg_once(stream.as_fd(), chunk, attached)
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
            match recvmsg_once(stream.as_fd(), &mut header[header_read..], &mut fds) {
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
            match recvmsg_once(stream.as_fd(), &mut payload[payload_read..], &mut fds) {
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
