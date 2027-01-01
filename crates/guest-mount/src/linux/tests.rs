use super::*;
use alan_ap::{
    InProcessTransport, Request as Op, Response, read_tagged_request_frame, reference::MemFs,
    write_tagged_response_frame,
};
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
struct Peer {
    revoked: AtomicBool,
    hold_read: Mutex<Option<std::sync::mpsc::Sender<()>>>,
}

impl Peer {
    fn cancel_read<T: Send>(
        &self,
        runtime: &Runtime,
        wire: &Wire,
        read: impl FnOnce() -> T + Send,
    ) -> T {
        let (accepted, pending) = std::sync::mpsc::channel();
        *self.hold_read.lock().unwrap() = Some(accepted);
        std::thread::scope(|scope| {
            let request = scope.spawn(read);
            // Close only after the peer sees the request. A read started
            // on an already closed connection misses the teardown race.
            let received = pending.recv_timeout(Duration::from_secs(5));
            runtime.block_on(wire.close());
            received.unwrap();
            request.join().unwrap()
        })
    }
}

fn fixture() -> (View, Arc<Peer>) {
    let runtime = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    let peer = Arc::new(Peer::default());
    let control = peer.clone();
    let wire = runtime.block_on(async {
        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let (read, write) = client.into_split();
        let (input, mut output) = server.into_split();
        tokio::spawn(async move {
            let mut input = BufReader::new(input);
            let fs = MemFs::with_read_only_tree(
                (0..1300).map(|n| (format!("mnt/{n:064}"), b"payload".to_vec())),
            );
            let tree = InProcessTransport::new(Arc::new(fs));
            while let Ok(Some((tag, op))) = read_tagged_request_frame(&mut input).await {
                if matches!(op, Op::Read { .. })
                    && let Some(accepted) = control.hold_read.lock().unwrap().take()
                {
                    accepted.send(()).unwrap();
                    continue;
                }
                let mut result = match op {
                    // A legacy reader cannot rely on support for Discard.
                    Op::Discard { .. } => Err(ErrorCode::Unsupported),
                    Op::Clunk { .. } => tree.call(op).await,
                    _ if control.revoked.load(Ordering::Acquire) => Err(ErrorCode::NoAccess),
                    _ => tree.call(op).await,
                };
                if let Ok(Response::Stat { stat }) = &mut result {
                    // Even a writable upstream file is read-only in this view.
                    stat.writable = true;
                    stat.executable = true;
                }
                if write_tagged_response_frame(&mut output, tag, &result)
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        Arc::new(Wire::new(BufReader::new(read), write))
    });
    (
        View {
            nodes: Mutex::new(Nodes::new(Arc::from(["mnt".into()]))),
            wire,
            runtime,
        },
        peer,
    )
}

#[test]
fn pages_resume_at_complete_names_and_surface_errors() {
    let bytes = "α\nβ\nγ".as_bytes();
    let mut accepted = vec![];
    let mut offset = 0;
    while offset < bytes.len() as u64 {
        let mut full = false;
        visit_names(
            offset,
            |pos| Ok(bytes[pos as usize..].iter().copied().take(1).collect()),
            |name, next| {
                if full {
                    return Ok(true);
                }
                accepted.push(name.to_owned());
                offset = next;
                full = true;
                Ok(false)
            },
        )
        .unwrap();
    }
    assert_eq!(accepted, ["α", "β", "γ"]);
    let failed = visit_names(
        0,
        |pos| {
            if pos == 0 {
                Ok(b"part".to_vec())
            } else {
                Err(Errno::EIO)
            }
        },
        |_, _| panic!("partial name escaped"),
    );
    assert_eq!(failed, Err(Errno::EIO));
}

#[test]
fn open_handles_are_read_only_rechecked_and_closed_on_transport_failure() {
    let (view, peer) = fixture();
    let (path, a) = view.child(INodeNo::ROOT, &format!("{:064}", 0)).unwrap();
    view.nodes().unwrap().lookup(a.ino, path).unwrap();
    assert_eq!(
        (a.perm, a.uid, a.gid),
        (
            0o500,
            nix::unistd::geteuid().as_raw(),
            nix::unistd::getegid().as_raw()
        )
    );
    for flags in [nix::libc::O_WRONLY, nix::libc::O_RDWR, nix::libc::O_TRUNC] {
        assert_eq!(
            view.open_handle(a.ino, OpenFlags(flags), FileKind::File),
            Err(Errno::EROFS)
        );
    }
    let fh = view
        .open_handle(a.ino, OpenFlags(0), FileKind::File)
        .unwrap();
    view.nodes().unwrap().forget(a.ino, 1);
    let fid = view.nodes().unwrap().fid(a.ino, fh).unwrap();
    assert_eq!(view.call(view.wire.read(fid, 0, 10)).unwrap(), b"payload");
    peer.revoked.store(true, Ordering::Release);
    assert_eq!(view.call(view.wire.read(fid, 0, 10)), Err(Errno::EACCES));
    let interrupted = peer.cancel_read(&view.runtime, &view.wire, || {
        view.call(view.wire.read(fid, 0, 10))
    });
    assert_eq!(interrupted, Err(Errno::EIO));
    assert_eq!(view.release_handle(a.ino, fh), Err(Errno::EIO));
    assert_eq!(view.nodes().unwrap().fid(a.ino, fh), Err(Errno::EBADF));
    assert_eq!(view.nodes().unwrap().path(a.ino), Err(Errno::ESTALE));
}

#[test]
#[ignore = "requires an empty ALAN_TEST_FUSE_DIR and Linux /dev/fuse"]
fn mounted_projection_pages_parallel_reads_revoke_and_teardown() {
    let root = std::path::PathBuf::from(std::env::var_os("ALAN_TEST_FUSE_DIR").unwrap());
    assert!(fs::read_dir(&root).unwrap().next().is_none());
    let (view, peer) = fixture();
    let wire = view.wire.clone();
    let runtime = view.runtime.clone();
    let session = Session::new(view, &root, &config())
        .unwrap()
        .spawn()
        .unwrap();
    let mut names = fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(
        names,
        (0..1300).map(|n| format!("{n:064}")).collect::<Vec<_>>()
    );
    let file = root.join(&names[0]);
    let stat = fs::metadata(&file).unwrap();
    assert_eq!(stat.uid(), nix::unistd::geteuid().as_raw());
    assert_eq!(stat.gid(), nix::unistd::getegid().as_raw());
    assert_eq!(stat.mode() & 0o777, 0o500);
    assert!(fs::write(&file, b"no").is_err());
    assert!(fs::create_dir(root.join("denied")).is_err());
    std::thread::scope(|scope| {
        for name in &names[..8] {
            let path = root.join(name);
            scope.spawn(move || assert_eq!(fs::read(path).unwrap(), b"payload"));
        }
    });
    let mut reader = fs::File::open(file).unwrap();
    peer.revoked.store(true, Ordering::Release);
    assert!(reader.read(&mut [0; 8]).is_err());
    let interrupted = peer.cancel_read(&runtime, &wire, || reader.read(&mut [0; 8]));
    assert_eq!(
        interrupted.unwrap_err().raw_os_error(),
        Some(nix::libc::EIO)
    );
    drop(reader);
    session.umount_and_join().unwrap();
    assert_eq!(Arc::strong_count(&wire), 1);
    assert!(fs::read_dir(&root).unwrap().next().is_none());
}

#[test]
fn paged_wire_listing_does_not_pin_names_or_block_other_file_reads() {
    let (view, peer) = fixture();
    let root = INodeNo::ROOT;
    let dir = view.open_handle(root, OpenFlags(0), FileKind::Dir).unwrap();
    let (path, held) = view.child(root, &format!("{:064}", 17)).unwrap();
    view.nodes().unwrap().lookup(held.ino, path).unwrap();
    let file = view
        .open_handle(held.ino, OpenFlags(0), FileKind::File)
        .unwrap();
    view.nodes().unwrap().forget(held.ino, 1);
    let fid = view.nodes().unwrap().fid(held.ino, file).unwrap();
    let mut offset = 0;
    let mut total = 0;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..32 {
                assert_eq!(view.call(view.wire.read(fid, 0, 7)).unwrap(), b"payload");
            }
        });
        loop {
            let mut count = 0;
            view.list(root, dir, offset, |_, next, name| {
                if count == 67 {
                    return true;
                }
                assert_eq!(name, format!("{total:064}"));
                offset = next;
                count += 1;
                total += 1;
                false
            })
            .unwrap();
            if count == 0 {
                break;
            }
        }
    });
    assert_eq!(total, 1300);
    assert!(offset > u64::from(CHUNK));
    peer.revoked.store(true, Ordering::Release);
    assert_eq!(view.list(root, dir, 0, |_, _, _| false), Err(Errno::EACCES));
    view.release_handle(root, dir).unwrap();
    view.release_handle(held.ino, file).unwrap();
    assert_eq!(view.nodes().unwrap().path(held.ino), Err(Errno::ESTALE));
}
