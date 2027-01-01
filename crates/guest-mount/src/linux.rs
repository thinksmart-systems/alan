//! Two FUSE views over one private aP connection. The Host owns all access
//! decisions. The guest never receives a login socket or a project mount.
use std::collections::HashMap;
use std::ffi::OsStr;
use std::process::{Command, ExitCode};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use alan_ap::{
    ErrorCode, Fid, FileKind, OpenMode, Request as Op, Response, Stat, WireTransportClient,
};
use anyhow::Context;
use fuser::*;
use rustix::thread;
use tokio::io::BufReader;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::runtime::Runtime;

const SOCKET: &str = "/run/alan/ap.sock";
const CHUNK: u32 = 64 * 1024;

type Writers = HashMap<Vec<String>, Fid>;

struct View {
    paths: Mutex<Vec<Vec<String>>>,
    runtime: Arc<Runtime>,
    writers: Arc<(Mutex<Writers>, Condvar)>,
    wire: Arc<Mutex<WireTransportClient<BufReader<OwnedReadHalf>, OwnedWriteHalf>>>,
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
            .build()?,
    );
    let (reader, writer) = {
        let _entered = runtime.enter();
        tokio::net::UnixStream::from_std(socket)?.into_split()
    };
    let wire = Arc::new(Mutex::new(WireTransportClient::new(
        BufReader::new(reader),
        writer,
    )));
    let writers = Arc::new((Mutex::new(Writers::new()), Condvar::new()));
    let mut mounts = Vec::new();
    for path in ["/mnt", "/agent/self"] {
        let view = View {
            paths: Mutex::new(vec![path[1..].split('/').map(str::to_owned).collect()]),
            runtime: runtime.clone(),
            writers: writers.clone(),
            wire: wire.clone(),
        };
        anyhow::ensure!(
            matches!(view.path(INodeNo::ROOT).and_then(|p| view.attr(p, None)), Ok(a) if a.kind == FileType::Directory),
            "missing scoped directory {path}"
        );
        std::fs::create_dir_all(path)?;
        mounts.push(Session::new(view, path, &Config::default())?);
    }
    // Mount before spawning any thread. Both FUSE workers and the workload
    // must inherit the same empty capability sets, including after exec.
    drop_capabilities()?;
    let _sessions = mounts
        .into_iter()
        .map(Session::spawn)
        .collect::<std::io::Result<Vec<_>>>()?;
    let mut shell = Command::new("/bin/sh");
    if command == "--vsock" {
        shell.arg("/start");
    } else {
        shell.arg("-c").arg(command).args(args);
    }
    let status = shell.status()?;
    // Linux can deliver the final release after the shell exits. Keep both
    // mounts alive until the Host acknowledges all writable clunks.
    let (active, drained) = &*writers;
    let _guard = drained
        .wait_while(
            active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            |map| !map.is_empty(),
        )
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Ok(ExitCode::from(status.code().unwrap_or(1) as u8))
}

impl View {
    fn call(&self, op: Op) -> Result<Response, Errno> {
        let mut wire = self.wire.lock().map_err(|_| Errno::EIO)?;
        self.runtime
            .block_on(wire.call(op))
            .map_err(|error| match error {
                ErrorCode::NotFound => Errno::ENOENT,
                ErrorCode::NoAccess | ErrorCode::SecretRedacted => Errno::EACCES,
                ErrorCode::NotDirectory => Errno::ENOTDIR,
                ErrorCode::IsDirectory => Errno::EISDIR,
                ErrorCode::BadRequest | ErrorCode::OffsetExpired => Errno::EINVAL,
                _ => Errno::EIO,
            })
    }

    fn path(&self, ino: INodeNo) -> Result<Vec<String>, Errno> {
        let index = ino.0.checked_sub(1).ok_or(Errno::ENOENT)?;
        self.paths
            .lock()
            .map_err(|_| Errno::EIO)?
            .get(index as usize)
            .cloned()
            .ok_or(Errno::ENOENT)
    }

    fn walk(&self, names: Vec<String>) -> Result<Fid, Errno> {
        let fid = Fid::fresh();
        let response = self.call(Op::Walk {
            fid: Fid::ROOT,
            newfid: fid,
            names,
        })?;
        if !matches!(response,Response::Walk{qid} if matches!(qid.kind,FileKind::Dir|FileKind::File))
        {
            self.call(Op::Clunk { fid })?;
            return Err(Errno::ENOENT);
        }
        Ok(fid)
    }

    fn attr(&self, path: Vec<String>, fh: Option<FileHandle>) -> Result<FileAttr, Errno> {
        // Linux may omit the handle even on fstat and SEEK_END. In that
        // case stat the sole open writer so the length includes pending bytes.
        let writer = self
            .writers
            .0
            .lock()
            .map_err(|_| Errno::EIO)?
            .get(&path)
            .copied();
        let response = if let Some(fid) = fh.map(|h| Fid::new(h.0)).or(writer) {
            self.call(Op::Stat { fid })
        } else {
            let fid = self.walk(path.clone())?;
            let stat = self.call(Op::Stat { fid });
            self.call(Op::Clunk { fid })?;
            stat
        };
        let Response::Stat {
            stat:
                Stat {
                    qid,
                    length,
                    writable,
                    ..
                },
        } = response?
        else {
            return Err(Errno::EIO);
        };
        let (kind, perm) = match qid.kind {
            FileKind::Dir => (FileType::Directory, 0o500),
            FileKind::File => (FileType::RegularFile, if writable { 0o600 } else { 0o400 }),
            FileKind::Stream | FileKind::Clone => return Err(Errno::ENOENT),
        };
        // Remember only names the Host confirmed. Negative lookups allocate no inode.
        let ino = {
            let mut paths = self.paths.lock().map_err(|_| Errno::EIO)?;
            if let Some(i) = paths.iter().position(|p| p == &path) {
                INodeNo(1 + i as u64)
            } else {
                if paths.len() >= 65536 {
                    return Err(Errno::ENOSPC);
                }
                paths.push(path);
                INodeNo(paths.len() as u64)
            }
        };
        Ok(FileAttr {
            ino,
            kind,
            perm,
            size: length,
            blocks: length.div_ceil(512),
            atime: UNIX_EPOCH,
            mtime: UNIX_EPOCH,
            ctime: UNIX_EPOCH,
            crtime: UNIX_EPOCH,
            nlink: 1,
            uid: 0,
            gid: 0,
            rdev: 0,
            flags: 0,
            blksize: 4096,
        })
    }

    fn child(&self, parent: INodeNo, name: &str) -> Result<FileAttr, Errno> {
        if matches!(name, "" | "." | "..") || name.contains(['/', '\0']) {
            return Err(Errno::ENOENT);
        }
        let mut path = self.path(parent)?;
        path.push(name.to_owned());
        self.attr(path, None)
    }

    fn open_fid(&self, ino: INodeNo, mode: OpenMode) -> Result<Fid, Errno> {
        let fid = self.walk(self.path(ino)?)?;
        if let Err(e) = self.call(Op::Open { fid, mode }) {
            let _ = self.call(Op::Clunk { fid });
            return Err(e);
        }
        Ok(fid)
    }
}

impl Filesystem for View {
    fn init(&mut self, _: &Request, config: &mut KernelConfig) -> std::io::Result<()> {
        config
            .set_max_write(CHUNK)
            .map_err(|_| std::io::Error::other("guest write size unavailable"))?;
        Ok(())
    }
    fn lookup(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        match name
            .to_str()
            .ok_or(Errno::ENOENT)
            .and_then(|n| self.child(parent, n))
        {
            Ok(attr) => reply.entry(&Duration::ZERO, &attr, Generation(0)),
            Err(e) => reply.error(e),
        }
    }
    fn getattr(&self, _: &Request, ino: INodeNo, fh: Option<FileHandle>, reply: ReplyAttr) {
        match self.path(ino).and_then(|p| self.attr(p, fh)) {
            Ok(attr) => reply.attr(&Duration::ZERO, &attr),
            Err(e) => reply.error(e),
        }
    }
    fn open(&self, _: &Request, ino: INodeNo, flags: OpenFlags, _: bool, reply: ReplyOpen) {
        let mode = match flags.acc_mode() {
            OpenAccMode::O_RDONLY => OpenMode::Read,
            // FUSE handles truncation separately (unsupported here). aP Write
            // starts empty, so partial and append opens need the existing bytes.
            OpenAccMode::O_WRONLY | OpenAccMode::O_RDWR => OpenMode::ReadWrite,
        };
        let open = || {
            if mode == OpenMode::Read {
                return self.open_fid(ino, mode);
            }
            let path = self.path(ino)?;
            let mut active = self.writers.0.lock().map_err(|_| Errno::EIO)?;
            if active.contains_key(&path) {
                return Err(Errno::EBUSY);
            }
            let fid = self.open_fid(ino, mode)?;
            active.insert(path, fid);
            Ok(fid)
        };
        match open() {
            Ok(fid) => reply.opened(FileHandle(fid.as_u64()), FopenFlags::FOPEN_DIRECT_IO),
            Err(e) => reply.error(e),
        }
    }
    fn read(
        &self,
        _: &Request,
        _: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyData,
    ) {
        match self.call(Op::Read {
            fid: Fid::new(fh.0),
            offset,
            count: size.min(CHUNK),
        }) {
            Ok(Response::Read { data }) => reply.data(&data),
            Err(e) => reply.error(e),
            _ => reply.error(Errno::EIO),
        }
    }
    fn write(
        &self,
        _: &Request,
        _: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _: WriteFlags,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        match self.call(Op::Write {
            fid: Fid::new(fh.0),
            offset,
            data: data.to_vec(),
        }) {
            Ok(Response::Write { count }) => reply.written(count),
            Err(e) => reply.error(e),
            _ => reply.error(Errno::EIO),
        }
    }
    // flush runs for each dup/fork close. Only release owns the last reference.
    fn release(
        &self,
        _: &Request,
        _: INodeNo,
        fh: FileHandle,
        flags: OpenFlags,
        _: Option<LockOwner>,
        _: bool,
        reply: ReplyEmpty,
    ) {
        let result = self.call(Op::Clunk {
            fid: Fid::new(fh.0),
        });
        if flags.acc_mode() != OpenAccMode::O_RDONLY {
            // Linux ignores release errors. Fail the workload on a lost commit.
            if result.is_err() {
                std::process::exit(1);
            }
            let (active, drained) = &*self.writers;
            let mut writers = active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            writers.retain(|_, fid| fid.as_u64() != fh.0);
            if writers.is_empty() {
                drained.notify_one();
            }
        }
        match result {
            Ok(_) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }
    fn readdir(
        &self,
        _: &Request,
        ino: INodeNo,
        _: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let entries = (|| {
            let fid = self.open_fid(ino, OpenMode::Read)?;
            let response = self.call(Op::Read {
                fid,
                offset: 0,
                count: CHUNK,
            });
            self.call(Op::Clunk { fid })?;
            let Response::Read { data } = response? else {
                return Err(Errno::EIO);
            };
            if data.len() >= CHUNK as usize {
                return Err(Errno::EOVERFLOW);
            }
            for (i, name) in std::str::from_utf8(&data)
                .map_err(|_| Errno::EIO)?
                .lines()
                .enumerate()
                .skip(offset as usize)
            {
                match self.child(ino, name) {
                    Ok(a) => {
                        if reply.add(a.ino, 1 + i as u64, a.kind, name) {
                            break;
                        }
                    }
                    Err(Errno::ENOENT) => continue,
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        })();
        match entries {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }
}
