//! Verify local-only transport and isolated macOS mount lifecycle.
use std::fs;
use std::os::unix::fs::MetadataExt;
#[cfg(target_os = "macos")]
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use alan_ap::reference::MemFs;
use tokio::net::UnixStream;

use super::nfs_server::{LocalServer, authorized_peer};
use super::rpc::{
    AuthUnix, MSG_DENIED, NFS_PROGRAM, NFS_VERSION, NfsProc, REJECT_AUTH_ERROR, RpcAuth,
    encode_rpc_call, read_rpc_record, write_rpc_record,
};
use super::tests::parse_accepted_reply;

#[tokio::test]
async fn local_rpc_requires_verified_peer_and_owner_credentials() {
    let server = LocalServer::start(Arc::new(MemFs::empty()), Default::default()).unwrap();
    let socket = server.socket.clone();
    assert_eq!(fs::metadata(&socket).unwrap().mode() & 0o777, 0o600);
    assert_eq!(
        fs::metadata(socket.parent().unwrap()).unwrap().mode() & 0o777,
        0o700
    );
    let mut stream = UnixStream::connect(&socket).await.unwrap();
    let owner = crate::local::endpoint::current_uid();
    assert!(authorized_peer(&stream, owner));
    assert!(!authorized_peer(&stream, owner.wrapping_add(1)));
    let call = encode_rpc_call(
        55,
        NFS_PROGRAM,
        NFS_VERSION,
        NfsProc::Null as u32,
        &RpcAuth::None,
        &[],
    )
    .unwrap();
    write_rpc_record(&mut stream, &call).await.unwrap();
    let reply = read_rpc_record(&mut stream).await.unwrap().unwrap();
    assert_eq!(parse_accepted_reply(&reply, 55).remaining(), 0);
    for auth in [
        RpcAuth::None,
        RpcAuth::Unix(AuthUnix {
            stamp: 0,
            machine_name: "local".into(),
            uid: owner.wrapping_add(1),
            gid: 0,
            aux_gids: vec![],
        }),
    ] {
        let call = encode_rpc_call(
            56,
            NFS_PROGRAM,
            NFS_VERSION,
            NfsProc::Read as u32,
            &auth,
            &[],
        )
        .unwrap();
        write_rpc_record(&mut stream, &call).await.unwrap();
        let reply = read_rpc_record(&mut stream).await.unwrap().unwrap();
        let mut header = super::xdr::XdrReader::new(&reply).unwrap();
        assert_eq!(header.read_u32().unwrap(), 56);
        let _ = header.read_u32().unwrap();
        assert_eq!(header.read_u32().unwrap(), MSG_DENIED);
        assert_eq!(header.read_u32().unwrap(), REJECT_AUTH_ERROR);
    }
    server.shutdown().await;
    assert!(!socket.exists());
    assert!(read_rpc_record(&mut stream).await.unwrap().is_none());
}

#[cfg(target_os = "macos")]
fn private_dir() -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("alan-projection-test-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn rejects_shared_parents_links_and_preexisting_content_before_mount() {
    use super::mount::ReifiedMountHandle;
    let tmp = private_dir().unwrap();
    let shared = tmp.path().join("shared");
    fs::create_dir(&shared).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
    let foreign = tmp.path().join("old");
    fs::create_dir(&foreign).unwrap();
    let marker = foreign.join("instance.json");
    fs::write(&marker, br#"{"pid":0}"#).unwrap();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&foreign, &link).unwrap();
    for target in [shared.join("mount"), link, foreign] {
        let err = ReifiedMountHandle::mount_at(target, Arc::new(MemFs::empty()))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unavailable"));
    }
    assert!(!shared.join("mount").exists());
    assert_eq!(fs::read(marker).unwrap(), br#"{"pid":0}"#);
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn macos_live_zero_root_nfs_mount_read_sandbox_exec_and_rofs() {
    use std::process::Command;

    use alan_ap::{ImportedFileServer, export_file_server};
    use tokio::io::BufReader;

    use super::mount::ReifiedMountHandle;
    use super::tests::DynamicTestFs;

    let tmp = private_dir().unwrap();
    assert_ne!(crate::local::endpoint::current_uid(), 0);
    let mount_point = tmp.path().join("reified-ap");
    // As in LocalAttachment, project an imported aP endpoint rather than
    // granting the NFS reader a direct reference to the backend.
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (reader, writer) = tokio::io::split(server);
    let export = tokio::spawn(export_file_server(
        Arc::new(DynamicTestFs::new().await),
        BufReader::new(reader),
        writer,
    ));
    let (reader, writer) = tokio::io::split(client);
    let fs_server = Arc::new(ImportedFileServer::new(BufReader::new(reader), writer));

    let handle = ReifiedMountHandle::mount_at(mount_point.clone(), fs_server)
        .await
        .expect("private AF_LOCAL mount_nfs should mount the disposable fixture");
    assert_eq!(handle.mount_point(), mount_point.canonicalize().unwrap());

    // 1. Standard POSIX utilities: ls, cat, grep.
    let ls_out = Command::new("/bin/ls")
        .arg(&mount_point)
        .output()
        .expect("run ls");
    assert!(ls_out.status.success(), "ls failed: {:?}", ls_out);
    let ls_text = String::from_utf8_lossy(&ls_out.stdout);
    assert!(ls_text.contains("hello.txt"), "ls output: {ls_text}");
    assert!(ls_text.contains("sub"), "ls output: {ls_text}");
    assert!(ls_text.contains("events"), "ls output: {ls_text}");
    assert!(ls_text.contains("status"), "ls output: {ls_text}");

    let cat_hello = Command::new("/bin/cat")
        .arg(mount_point.join("hello.txt"))
        .output()
        .expect("run cat hello.txt");
    assert!(cat_hello.status.success());
    assert_eq!(cat_hello.stdout, b"hello alan9 nfs\nline two needle\n");

    let cat_nested = Command::new("/bin/cat")
        .arg(mount_point.join("sub/nested.txt"))
        .output()
        .expect("run cat sub/nested.txt");
    assert!(cat_nested.status.success());
    assert_eq!(cat_nested.stdout, b"deep nested content\n");

    // Dynamic Stream and zero-stat status nodes are readable via plain cat without blocking!
    let cat_stream = Command::new("/bin/cat")
        .arg(mount_point.join("events"))
        .output()
        .expect("run cat events");
    assert!(cat_stream.status.success());
    assert_eq!(cat_stream.stdout, b"event-1: ready\nevent-2: ok\n");

    let cat_status = Command::new("/bin/cat")
        .arg(mount_point.join("status"))
        .output()
        .expect("run cat status");
    assert!(cat_status.status.success());
    assert_eq!(cat_status.stdout, b"state=healthy\nmode=ro\n");

    let grep_out = Command::new("/usr/bin/grep")
        .arg("needle")
        .arg(mount_point.join("hello.txt"))
        .output()
        .expect("run grep");
    assert!(grep_out.status.success());
    assert_eq!(grep_out.stdout, b"line two needle\n");

    // 2. Seatbelt sandbox-exec with `(deny network*)` still reads transparently through kernel NFSv3!
    let sb_profile = "(version 1)\n(allow default)\n(deny network*)\n";
    let sb_cat = Command::new("/usr/bin/sandbox-exec")
        .arg("-p")
        .arg(sb_profile)
        .arg("/bin/cat")
        .arg(mount_point.join("hello.txt"))
        .output()
        .expect("run sandbox-exec cat");
    assert!(
        sb_cat.status.success(),
        "sandbox-exec (deny network*) cat failed: stderr={}",
        String::from_utf8_lossy(&sb_cat.stderr)
    );
    assert_eq!(sb_cat.stdout, b"hello alan9 nfs\nline two needle\n");

    let sb_grep = Command::new("/usr/bin/sandbox-exec")
        .arg("-p")
        .arg(sb_profile)
        .arg("/usr/bin/grep")
        .arg("healthy")
        .arg(mount_point.join("status"))
        .output()
        .expect("run sandbox-exec grep");
    assert!(
        sb_grep.status.success(),
        "sandbox-exec (deny network*) grep failed: stderr={}",
        String::from_utf8_lossy(&sb_grep.stderr)
    );
    assert_eq!(sb_grep.stdout, b"state=healthy\n");

    // 3. Writes fail with Read-only file system (EROFS).
    let write_err = fs::write(mount_point.join("new.txt"), b"nope")
        .expect_err("write to read-only NFS mount must fail");
    assert_eq!(
        write_err.raw_os_error(),
        Some(libc::EROFS),
        "expected EROFS, got {write_err:?}"
    );
    let mkdir_err = fs::create_dir(mount_point.join("newdir"))
        .expect_err("mkdir on read-only NFS mount must fail");
    assert_eq!(
        mkdir_err.raw_os_error(),
        Some(libc::EROFS),
        "expected EROFS, got {mkdir_err:?}"
    );
    let remove_err = fs::remove_file(mount_point.join("hello.txt"))
        .expect_err("remove on read-only NFS mount must fail");
    assert_eq!(
        remove_err.raw_os_error(),
        Some(libc::EROFS),
        "expected EROFS, got {remove_err:?}"
    );

    // 4. Clean unmount removes mount point cleanly.
    handle
        .unmount()
        .await
        .expect("clean unmount should succeed");
    assert!(!mount_point.exists());
    tokio::time::timeout(std::time::Duration::from_secs(2), export)
        .await
        .expect("NFS released its imported aP endpoint")
        .unwrap()
        .unwrap();
}
