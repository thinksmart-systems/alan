//! Read-only FUSE projections over one private, multiplexed aP connection.
//! The private build volume is a separate POSIX filesystem.
mod nodes;

use std::ffi::OsStr;
use std::process::{Command, ExitCode};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, UNIX_EPOCH};

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, ImportedFileServer, OpenMode, Stat};
use anyhow::Context;
use fuser::*;
use nodes::{Nodes, Path, inode};
use rustix::thread;
use tokio::io::BufReader;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::runtime::Runtime;

const SOCKET: &str = "/run/alan/ap.sock";
const CHUNK: u32 = 64 * 1024;

type Wire = ImportedFileServer<BufReader<OwnedReadHalf>, OwnedWriteHalf>;

struct View {
    nodes: Mutex<Nodes>,
    runtime: Arc<Runtime>,
    wire: Arc<Wire>,
}

fn config() -> Config {
    let mut config = Config::default();
    config.mount_options = vec![
        MountOption::RO,
        MountOption::DefaultPermissions,
        MountOption::NoDev,
        MountOption::NoSuid,
    ];
    config.n_threads = Some(4);
    config
}

fn drop_capabilities() -> anyhow::Result<()> {
    thread::set_no_new_privs(true)?;
    for (_, cap) in thread::CapabilitySet::all().iter_names() {
        if thread::capability_is_in_bounding_set(cap)? {
            thread::remove_capability_from_bounding_set(cap)?;
        }
    }
    let empty = thread::CapabilitySet::empty();
    thread::set_capabilities(
        None,
        thread::CapabilitySets {
            effective: empty,
            permitted: empty,
            inheritable: empty,
        },
    )?;
    Ok(())
}

pub(super) fn run() -> anyhow::Result<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next().context("missing guest command")?;
    if command == "--offline" {
        use std::os::unix::process::CommandExt;
        drop_capabilities()?;
        return Err(Command::new("/bin/sh").arg("/start").exec().into());
    }
    let socket = if command == "--vsock" {
        use nix::sys::socket::{self, AddressFamily, SockFlag, SockType, VsockAddr};
        use std::os::fd::AsRawFd;
        let fd = socket::socket(
            AddressFamily::Vsock,
            SockType::Stream,
            SockFlag::SOCK_CLOEXEC,
            None,
        )?;
        socket::connect(
            fd.as_raw_fd(),
            &VsockAddr::new(nix::libc::VMADDR_CID_HOST, 9100),
        )?;
        std::os::unix::net::UnixStream::from(fd)
    } else {
        std::fs::create_dir_all("/run/alan")?;
        let listener = std::os::unix::net::UnixListener::bind(SOCKET)?;
        let (socket, _) = listener.accept()?;
        std::fs::remove_file(SOCKET)?;
        socket
    };
    socket.set_nonblocking(true)?;
    let runtime = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()?,
    );
    let (reader, writer) = {
        let _entered = runtime.enter();
        tokio::net::UnixStream::from_std(socket)?.into_split()
    };
    let wire = {
        let _entered = runtime.enter();
        Arc::new(Wire::new(BufReader::new(reader), writer))
    };
    let mut mounts = Vec::new();
    for path in ["/mnt", "/agent/self"] {
        let view = View {
            nodes: Mutex::new(Nodes::new(
                path[1..].split('/').map(str::to_owned).collect(),
            )),
            runtime: runtime.clone(),
            wire: wire.clone(),
        };
        anyhow::ensure!(
            matches!(view.getattr_for(INodeNo::ROOT, None), Ok(a) if a.kind == FileType::Directory),
            "missing scoped directory {path}"
        );
        std::fs::create_dir_all(path)?;
        mounts.push(Session::new(view, path, &config())?);
    }
    // Mount before spawning any thread. Both FUSE workers and the workload
    // must inherit the same empty capability sets, including after exec.
    drop_capabilities()?;
    let sessions = mounts
        .into_iter()
        .map(Session::spawn)
        .collect::<std::io::Result<Vec<_>>>()?;
    let mut shell = Command::new("/bin/sh");
    if command == "--vsock" {
        shell.arg("/start");
    } else {
        shell.arg("-c").arg(command).args(args);
    }
    let status = shell.status();
    // Settle the shared attachment first, including requests still in flight
    // when the workload exits. The Host owns final discard on disconnect.
    runtime.block_on(wire.close());
    drop(sessions);
    Ok(ExitCode::from(status?.code().unwrap_or(1) as u8))
}

fn errno(error: ErrorCode) -> Errno {
    match error {
        ErrorCode::NotFound => Errno::ENOENT,
        ErrorCode::NoAccess | ErrorCode::SecretRedacted => Errno::EACCES,
        ErrorCode::NotDirectory => Errno::ENOTDIR,
        ErrorCode::IsDirectory => Errno::EISDIR,
        ErrorCode::BadRequest | ErrorCode::OffsetExpired => Errno::EINVAL,
        _ => Errno::EIO,
    }
}

fn attr(ino: INodeNo, stat: Stat) -> Result<FileAttr, Errno> {
    let (kind, perm) = match stat.qid.kind {
        FileKind::Dir => (FileType::Directory, 0o500),
        FileKind::File => (
            FileType::RegularFile,
            if stat.executable { 0o500 } else { 0o400 },
        ),
        FileKind::Stream | FileKind::Clone => return Err(Errno::ENOENT),
    };
    Ok(FileAttr {
        ino,
        kind,
        perm,
        size: stat.length,
        blocks: stat.length.div_ceil(512),
        atime: UNIX_EPOCH,
        mtime: UNIX_EPOCH,
        ctime: UNIX_EPOCH,
        crtime: UNIX_EPOCH,
        nlink: 1,
        uid: nix::unistd::geteuid().as_raw(),
        gid: nix::unistd::getegid().as_raw(),
        rdev: 0,
        flags: 0,
        blksize: 4096,
    })
}

impl View {
    fn nodes(&self) -> Result<MutexGuard<'_, Nodes>, Errno> {
        self.nodes.lock().map_err(|_| Errno::EIO)
    }

    fn call<T>(&self, op: impl Future<Output = Result<T, ErrorCode>>) -> Result<T, Errno> {
        self.runtime.block_on(async {
            match tokio::time::timeout(Duration::from_secs(30), op).await {
                Ok(result) => result.map_err(errno),
                Err(_) => {
                    // A timed-out walk may already own a remote fid. End the
                    // attachment so its owner settles that uncertainty.
                    self.wire.close().await;
                    Err(Errno::ETIMEDOUT)
                }
            }
        })
    }

    fn stat_path(&self, path: &[String]) -> Result<Stat, Errno> {
        let fid = Fid::fresh();
        self.call(self.wire.walk(Fid::ROOT, fid, path))?;
        match self.call(self.wire.stat(fid)) {
            Ok(stat) => {
                self.call(self.wire.clunk(fid))?;
                Ok(stat)
            }
            Err(error) => {
                let _ = self.call(self.wire.discard(fid));
                Err(error)
            }
        }
    }

    fn getattr_for(&self, ino: INodeNo, fh: Option<FileHandle>) -> Result<FileAttr, Errno> {
        let path = self.nodes()?.path(ino)?;
        let stat = if let Some(fh) = fh {
            let fid = self.nodes()?.fid(ino, fh)?;
            self.call(self.wire.stat(fid))?
        } else {
            self.stat_path(&path)?
        };
        if ino != INodeNo::ROOT && ino != inode(&path, stat.qid.path) {
            return Err(Errno::ESTALE);
        }
        attr(ino, stat)
    }

    fn child(&self, parent: INodeNo, name: &str) -> Result<(Path, FileAttr), Errno> {
        if matches!(name, "" | "." | "..") || name.contains(['/', '\0']) {
            return Err(Errno::ENOENT);
        }
        let mut path = self.nodes()?.path(parent)?.to_vec();
        path.push(name.to_owned());
        let stat = self.stat_path(&path)?;
        let ino = inode(&path, stat.qid.path);
        Ok((path.into(), attr(ino, stat)?))
    }

    fn open_handle(
        &self,
        ino: INodeNo,
        flags: OpenFlags,
        kind: FileKind,
    ) -> Result<FileHandle, Errno> {
        if flags.acc_mode() != OpenAccMode::O_RDONLY || flags.0 & nix::libc::O_TRUNC != 0 {
            return Err(Errno::EROFS);
        }
        let path = self.nodes()?.path(ino)?;
        let fid = Fid::fresh();
        let qid = self.call(self.wire.walk(Fid::ROOT, fid, &path))?;
        let opened = (|| {
            if qid.kind != kind || (ino != INodeNo::ROOT && ino != inode(&path, qid.path)) {
                return Err(Errno::ESTALE);
            }
            self.call(self.wire.open(fid, OpenMode::Read))?;
            self.nodes()?.open(ino, fid)
        })();
        if opened.is_err() {
            let _ = self.call(self.wire.discard(fid));
        }
        opened
    }

    fn release_handle(&self, ino: INodeNo, fh: FileHandle) -> Result<(), Errno> {
        let fid = self.nodes()?.release(ino, fh)?;
        // This handle can only be an ordinary file or directory opened
        // for Read. Its normal close remains compatible with older readers.
        self.call(self.wire.clunk(fid))
    }

    fn list(
        &self,
        ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        mut add: impl FnMut(FileAttr, u64, &str) -> bool,
    ) -> Result<(), Errno> {
        let fid = self.nodes()?.fid(ino, fh)?;
        visit_names(
            offset,
            |pos| self.call(self.wire.read(fid, pos, CHUNK)),
            |name, next| match self.child(ino, name) {
                Ok((_, attr)) => Ok(add(attr, next, name)),
                Err(Errno::ENOENT) => Ok(false),
                Err(e) => Err(e),
            },
        )
    }
}

// The cookie is the absolute aP byte offset following the accepted name.
// READDIR returns no lookup reference. The next page reuses the open fid,
// checks current authority again and starts with the first unaccepted name.
fn visit_names(
    mut pos: u64,
    mut read: impl FnMut(u64) -> Result<Vec<u8>, Errno>,
    mut add: impl FnMut(&str, u64) -> Result<bool, Errno>,
) -> Result<(), Errno> {
    let mut name = Vec::new();
    loop {
        let data = read(pos)?;
        if data.is_empty() {
            if !name.is_empty() {
                add(std::str::from_utf8(&name).map_err(|_| Errno::EIO)?, pos)?;
            }
            return Ok(());
        }
        for byte in data {
            pos = pos.checked_add(1).ok_or(Errno::EOVERFLOW)?;
            if byte == b'\n' {
                if add(std::str::from_utf8(&name).map_err(|_| Errno::EIO)?, pos)? {
                    return Ok(());
                }
                name.clear();
            } else if name.len() == 255 {
                return Err(Errno::ENAMETOOLONG);
            } else {
                name.push(byte);
            }
        }
    }
}

impl Filesystem for View {
    fn lookup(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let lookup = || {
            let (path, attr) = self.child(parent, name.to_str().ok_or(Errno::ENOENT)?)?;
            self.nodes()?.lookup(attr.ino, path)?;
            Ok(attr)
        };
        match lookup() {
            Ok(attr) => reply.entry(&Duration::ZERO, &attr, Generation(0)),
            Err(e) => reply.error(e),
        }
    }

    fn forget(&self, _: &Request, ino: INodeNo, nlookup: u64) {
        if let Ok(mut nodes) = self.nodes() {
            nodes.forget(ino, nlookup);
        }
    }

    fn getattr(&self, _: &Request, ino: INodeNo, fh: Option<FileHandle>, reply: ReplyAttr) {
        match self.getattr_for(ino, fh) {
            Ok(attr) => reply.attr(&Duration::ZERO, &attr),
            Err(e) => reply.error(e),
        }
    }

    fn open(&self, _: &Request, ino: INodeNo, flags: OpenFlags, _: bool, reply: ReplyOpen) {
        match self.open_handle(ino, flags, FileKind::File) {
            Ok(fh) => reply.opened(fh, FopenFlags::FOPEN_DIRECT_IO),
            Err(e) => reply.error(e),
        }
    }

    fn opendir(&self, _: &Request, ino: INodeNo, flags: OpenFlags, reply: ReplyOpen) {
        match self.open_handle(ino, flags, FileKind::Dir) {
            Ok(fh) => reply.opened(fh, FopenFlags::empty()),
            Err(e) => reply.error(e),
        }
    }

    fn read(
        &self,
        _: &Request,
        ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let read = || {
            let fid = self.nodes()?.fid(ino, fh)?;
            self.call(self.wire.read(fid, offset, size.min(CHUNK)))
        };
        match read() {
            Ok(data) => reply.data(&data),
            Err(e) => reply.error(e),
        }
    }

    fn release(
        &self,
        _: &Request,
        ino: INodeNo,
        fh: FileHandle,
        _: OpenFlags,
        _: Option<LockOwner>,
        _: bool,
        reply: ReplyEmpty,
    ) {
        match self.release_handle(ino, fh) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn releasedir(
        &self,
        _: &Request,
        ino: INodeNo,
        fh: FileHandle,
        _: OpenFlags,
        reply: ReplyEmpty,
    ) {
        match self.release_handle(ino, fh) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn readdir(
        &self,
        _: &Request,
        ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        match self.list(ino, fh, offset, |a, next, name| {
            reply.add(a.ino, next, a.kind, name)
        }) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }
}

#[cfg(test)]
mod tests;
