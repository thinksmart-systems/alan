//! Check read-only projection lifecycle and RPC.
#[cfg(target_os = "macos")]
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use alan_ap::reference::MemFs;
use tokio::net::TcpStream;

use super::nfs_server::NfsLoopbackServer;
use super::rpc::{
    NFS_PROGRAM, NFS_VERSION, NfsProc, RpcAuth, encode_rpc_call, read_rpc_record, write_rpc_record,
};
use super::tests::parse_accepted_reply;

#[tokio::test]
async fn loopback_tcp_server_binds_strictly_to_127_0_0_1_and_serves_rpc() {
    let server = NfsLoopbackServer::start(Arc::new(MemFs::with_read_only_file("hi.txt", b"ok")))
        .await
        .unwrap();
    assert_eq!(server.local_addr().ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert_ne!(server.port(), 0);

    let mut stream = TcpStream::connect(server.local_addr()).await.unwrap();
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

    server.shutdown().await;
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn macos_live_zero_root_nfs_mount_read_sandbox_exec_and_rofs() {
    use std::process::Command;

    use alan_ap::FileServer;

    use super::mount::ReifiedMountHandle;
    use super::tests::DynamicTestFs;

    let tmp = tempfile::TempDir::new().unwrap();
    let mount_point = tmp.path().join("reified-ap");
    let fs_server: Arc<dyn FileServer> = Arc::new(DynamicTestFs::new().await);

    let handle = ReifiedMountHandle::mount_at(mount_point.clone(), fs_server)
        .await
        .expect("zero-root /sbin/mount_nfs should mount loopback NFSv3");
    assert!(handle.is_mounted());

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
}
