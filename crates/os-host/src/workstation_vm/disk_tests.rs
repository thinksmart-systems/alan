//! White-box filesystem fidelity tests for Workstation VM disk cloning and snapshots:
//! sparse extents, modification timestamps, hard links, and umask-independent permissions.

use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::disk::{
    MIN_DISK_SIZE_BYTES, WorkstationDiskLayout, copy_dir_sparse_preserving, preserve_path_times,
};

fn set_mtime(path: &Path, secs: u64) -> SystemTime {
    let t = UNIX_EPOCH + Duration::from_secs(secs);
    OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
    t
}

fn mtime(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

fn mode_bits(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

#[test]
fn sparse_copy_and_snapshot_rollback_preserve_timestamps_permissions_and_hard_links() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let src_dir = dir.path().join("src");
    let nested_dir = src_dir.join("build");
    fs::create_dir_all(&nested_dir).unwrap();

    // 1. Zero-block sparse file (`blocks() == 0` early-return path) with explicit mode `0o660`.
    let zero_src = src_dir.join("zero.img");
    File::create(&zero_src)
        .unwrap()
        .set_len(2 * 1024 * 1024)
        .unwrap();
    fs::set_permissions(&zero_src, fs::Permissions::from_mode(0o660)).unwrap();
    let zero_mtime = set_mtime(&zero_src, 1_700_000_050);
    assert_eq!(fs::metadata(&zero_src).unwrap().blocks(), 0);

    // 2. Populated sparse file (`try_copy_sparse_extents` path) with world-writable mode `0o666`
    //    (normally stripped to `0o644` by a `022` umask unless fchmod restores it explicitly).
    let extent_src = src_dir.join("extents.img");
    {
        let mut f = File::create(&extent_src).unwrap();
        f.seek(SeekFrom::Start(512 * 1024)).unwrap();
        f.write_all(b"extent-payload").unwrap();
        f.set_len(2 * 1024 * 1024).unwrap();
    }
    fs::set_permissions(&extent_src, fs::Permissions::from_mode(0o666)).unwrap();
    let extent_mtime = set_mtime(&extent_src, 1_700_000_075);

    // 3. Source file older than build artifact, group-writable executable `0o775`, read-only `0o444`,
    //    backdated nested directory, dangling symlink, and cross-directory hard-link pair.
    let source_path = src_dir.join("lib.rs");
    fs::write(&source_path, b"pub fn v1() {}\n").unwrap();
    fs::set_permissions(&source_path, fs::Permissions::from_mode(0o666)).unwrap();
    let source_mtime = set_mtime(&source_path, 1_700_000_100);

    let artifact_path = nested_dir.join("lib.o");
    fs::write(&artifact_path, b"compiled-v1").unwrap();
    fs::set_permissions(&artifact_path, fs::Permissions::from_mode(0o775)).unwrap();
    let artifact_mtime = set_mtime(&artifact_path, 1_700_000_200);

    let readonly_path = src_dir.join("readonly.txt");
    fs::write(&readonly_path, b"immutable").unwrap();
    let readonly_mtime = set_mtime(&readonly_path, 1_700_000_120);
    fs::set_permissions(&readonly_path, fs::Permissions::from_mode(0o444)).unwrap();

    // Cross-directory hard links sharing one inode.
    let hard_a = src_dir.join("shared-a.txt");
    let hard_b = nested_dir.join("shared-b.txt");
    fs::write(&hard_a, b"shared-initial").unwrap();
    fs::set_permissions(&hard_a, fs::Permissions::from_mode(0o664)).unwrap();
    let hard_mtime = set_mtime(&hard_a, 1_700_000_140);
    fs::hard_link(&hard_a, &hard_b).unwrap();
    assert_eq!(
        fs::metadata(&hard_a).unwrap().ino(),
        fs::metadata(&hard_b).unwrap().ino()
    );
    assert_eq!(fs::metadata(&hard_a).unwrap().nlink(), 2);

    preserve_path_times(&nested_dir, &fs::metadata(&readonly_path).unwrap()).unwrap();
    std::os::unix::fs::symlink(
        "/usr/bin/nonexistent-guest-tool",
        src_dir.join("guest-link"),
    )
    .unwrap();

    let dst_dir = dir.path().join("dst");
    copy_dir_sparse_preserving(&src_dir, &dst_dir).unwrap();

    // Verify sparse layout, mtimes, and umask-independent permissions.
    let zero_dst = fs::metadata(dst_dir.join("zero.img")).unwrap();
    assert_eq!(zero_dst.len(), 2 * 1024 * 1024);
    assert_eq!(zero_dst.blocks(), 0);
    assert_eq!(zero_dst.modified().unwrap(), zero_mtime);
    assert_eq!(mode_bits(&dst_dir.join("zero.img")), 0o660);

    let extent_dst = fs::metadata(dst_dir.join("extents.img")).unwrap();
    assert_eq!(extent_dst.len(), 2 * 1024 * 1024);
    assert_eq!(extent_dst.modified().unwrap(), extent_mtime);
    assert_eq!(mode_bits(&dst_dir.join("extents.img")), 0o666);

    assert_eq!(mtime(&dst_dir.join("lib.rs")), source_mtime);
    assert_eq!(mode_bits(&dst_dir.join("lib.rs")), 0o666);
    assert_eq!(mtime(&dst_dir.join("build/lib.o")), artifact_mtime);
    assert_eq!(mode_bits(&dst_dir.join("build/lib.o")), 0o775);
    assert!(mtime(&dst_dir.join("build/lib.o")) > mtime(&dst_dir.join("lib.rs")));
    assert_eq!(mtime(&dst_dir.join("readonly.txt")), readonly_mtime);
    assert_eq!(mode_bits(&dst_dir.join("readonly.txt")), 0o444);
    assert_eq!(mtime(&dst_dir.join("build")), readonly_mtime);
    assert_eq!(
        fs::read_link(dst_dir.join("guest-link")).unwrap(),
        Path::new("/usr/bin/nonexistent-guest-tool")
    );

    // Verify copied hard links still share one distinct destination inode (not linked to source).
    let dst_hard_a = dst_dir.join("shared-a.txt");
    let dst_hard_b = dst_dir.join("build/shared-b.txt");
    let meta_a = fs::metadata(&dst_hard_a).unwrap();
    let meta_b = fs::metadata(&dst_hard_b).unwrap();
    assert_eq!(meta_a.dev(), meta_b.dev());
    assert_eq!(meta_a.ino(), meta_b.ino());
    assert_ne!(meta_a.ino(), fs::metadata(&hard_a).unwrap().ino());
    assert_eq!(meta_a.nlink(), 2);
    assert_eq!(meta_a.modified().unwrap(), hard_mtime);
    assert_eq!(mode_bits(&dst_hard_a), 0o664);

    // Writing through one restored alias updates the other without touching the source.
    fs::write(&dst_hard_b, b"mutated-via-alias").unwrap();
    assert_eq!(fs::read(&dst_hard_a).unwrap(), b"mutated-via-alias");
    assert_eq!(fs::read(&hard_a).unwrap(), b"shared-initial");

    // 4. Full snapshot + destructive rewrite + rollback preserves mtimes, modes, and hard links.
    let layout = WorkstationDiskLayout::from_root(dir.path().join("ws-fidelity"));
    layout.ensure_provisioned(MIN_DISK_SIZE_BYTES).unwrap();
    let ws_src = layout.personal_dir.join("main.rs");
    let ws_art = layout.personal_dir.join("main.o");
    let ws_link_a = layout.personal_dir.join("alias-a.txt");
    let ws_link_b = layout.personal_dir.join("alias-b.txt");
    fs::write(&ws_src, b"fn main() {}").unwrap();
    fs::write(&ws_art, b"obj-v1").unwrap();
    fs::write(&ws_link_a, b"linked-v1").unwrap();
    fs::hard_link(&ws_link_a, &ws_link_b).unwrap();
    fs::set_permissions(&ws_src, fs::Permissions::from_mode(0o666)).unwrap();
    fs::set_permissions(&ws_art, fs::Permissions::from_mode(0o775)).unwrap();
    let ws_src_mtime = set_mtime(&ws_src, 1_700_000_100);
    let ws_art_mtime = set_mtime(&ws_art, 1_700_000_250);

    layout.create_snapshot("snap-fidelity", None).unwrap();
    fs::write(&ws_src, b"fn main() { panic!() }").unwrap();
    fs::set_permissions(&ws_src, fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(&ws_link_b).unwrap();
    fs::write(&ws_link_b, b"unlinked-corrupt").unwrap();
    layout.rollback_to_snapshot("snap-fidelity").unwrap();

    assert_eq!(mtime(&ws_src), ws_src_mtime);
    assert_eq!(mtime(&ws_art), ws_art_mtime);
    assert!(mtime(&ws_art) > mtime(&ws_src));
    assert_eq!(mode_bits(&ws_src), 0o666);
    assert_eq!(mode_bits(&ws_art), 0o775);
    assert_eq!(fs::read(&ws_link_a).unwrap(), b"linked-v1");
    assert_eq!(fs::read(&ws_link_b).unwrap(), b"linked-v1");
    // Hard-link identity MUST be preserved across snapshot/rollback on EVERY backing
    // (macOS APFS per-file clonefile, Linux FICLONE, and SparseCopy fallback).
    let m_a = fs::metadata(&ws_link_a).unwrap();
    let m_b = fs::metadata(&ws_link_b).unwrap();
    assert_eq!(m_a.dev(), m_b.dev());
    assert_eq!(m_a.ino(), m_b.ino());
    assert_eq!(m_a.nlink(), 2);
    fs::write(&ws_link_b, b"linked-after-rollback").unwrap();
    assert_eq!(fs::read(&ws_link_a).unwrap(), b"linked-after-rollback");
}

#[test]
fn snapshot_clone_preserves_named_pipes_and_skips_ephemeral_sockets() {
    use std::os::unix::fs::FileTypeExt;
    use std::os::unix::net::UnixListener;

    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let layout = WorkstationDiskLayout::from_root(dir.path().join("ws-fifo"));
    layout.ensure_provisioned(MIN_DISK_SIZE_BYTES).unwrap();

    // Create a named pipe with explicit mode `0o664`, backdated mtime, and a hard-link alias.
    let ref_file = dir.path().join("ref-time");
    fs::write(&ref_file, b"t").unwrap();
    let fifo_mtime = set_mtime(&ref_file, 1_700_000_180);
    let fifo_a = layout.personal_dir.join("jobs.fifo");
    let fifo_b = layout.personal_dir.join("jobs-alias.fifo");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo_a)
        .status()
        .unwrap();
    assert!(status.success());
    fs::set_permissions(&fifo_a, fs::Permissions::from_mode(0o664)).unwrap();
    preserve_path_times(&fifo_a, &fs::metadata(&ref_file).unwrap()).unwrap();
    fs::hard_link(&fifo_a, &fifo_b).unwrap();

    // 1. Direct sparse-copy traversal preserves FIFO type, mode, mtime, and hard-link inode.
    let copied = dir.path().join("sparse-fifo-copy");
    copy_dir_sparse_preserving(&layout.personal_dir, &copied).unwrap();
    let c_a = fs::symlink_metadata(copied.join("jobs.fifo")).unwrap();
    let c_b = fs::symlink_metadata(copied.join("jobs-alias.fifo")).unwrap();
    assert!(c_a.file_type().is_fifo());
    assert_eq!(c_a.mode() & 0o7777, 0o664);
    assert_eq!(c_a.modified().unwrap(), fifo_mtime);
    assert_eq!(c_a.ino(), c_b.ino());
    assert_eq!(c_a.nlink(), 2);

    // 2. Full snapshot + destructive removal + rollback restores the FIFO intact.
    layout.create_snapshot("snap-fifo", None).unwrap();
    fs::remove_file(&fifo_a).unwrap();
    fs::remove_file(&fifo_b).unwrap();
    layout.rollback_to_snapshot("snap-fifo").unwrap();
    let r_a = fs::symlink_metadata(&fifo_a).unwrap();
    let r_b = fs::symlink_metadata(&fifo_b).unwrap();
    assert!(r_a.file_type().is_fifo());
    assert_eq!(r_a.mode() & 0o7777, 0o664);
    assert_eq!(r_a.modified().unwrap(), fifo_mtime);
    assert_eq!(r_a.ino(), r_b.ino());
    assert_eq!(r_a.nlink(), 2);

    // 3. Ephemeral Unix domain sockets (e.g. gpg-agent / ssh-agent / daemon sockets) are skipped
    //    cleanly instead of breaking offline/online snapshots while FIFOs & regular files survive.
    let sock_path = layout.personal_dir.join("ephemeral.sock");
    let _listener = UnixListener::bind(&sock_path).unwrap();
    let keep_file = layout.personal_dir.join("after-sock.txt");
    fs::write(&keep_file, b"kept-alongside-socket").unwrap();
    layout
        .create_snapshot("snap-with-socket", None)
        .expect("ephemeral Unix domain sockets must be skipped cleanly");
    drop(_listener);
    let _ = fs::remove_file(&sock_path);
    fs::remove_file(&keep_file).unwrap();
    layout.rollback_to_snapshot("snap-with-socket").unwrap();
    assert!(!sock_path.exists(), "ephemeral socket must not be cloned");
    assert_eq!(fs::read(&keep_file).unwrap(), b"kept-alongside-socket");
    assert!(fs::symlink_metadata(&fifo_a).unwrap().file_type().is_fifo());
}

#[test]
fn copy_sparse_file_and_snapshot_preserve_inline_and_randomized_sparse_files_byte_for_byte() {
    use super::disk::copy_sparse_file;

    // Deterministic xorshift64* PRNG (no extra crate dependency) covering 128 diverse layouts:
    // 0-byte, tiny inline (< 64 B), ext4 delayed-alloc small files, block boundaries (4095/4096/4097),
    // pure-zero sparse files, and multi-chunk (> 64 KiB) hole/data mixes.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn range(&mut self, max: usize) -> usize {
            (self.next() as usize) % max
        }
    }

    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let layout = WorkstationDiskLayout::from_root(dir.path().join("ws-proptest"));
    layout.ensure_provisioned(MIN_DISK_SIZE_BYTES).unwrap();
    let mut rng = Rng(0xA1A9_5EA1_D15C_2026);
    let mut expected_map: Vec<(String, Vec<u8>)> = Vec::new();

    // Explicit edge sizes first (especially tiny inline/delayed-allocation files that can report
    // `st_blocks == 0` on Linux ext4 before writeback).
    for (idx, payload) in [
        Vec::new(),
        vec![0x7F],
        b"tiny inline ext4 file".to_vec(),
        vec![0u8; 32],
        vec![0u8; 131_072],
        {
            let mut v = vec![0u8; 4097];
            v[4096] = 0xAA;
            v
        },
        {
            let mut v = vec![0u8; 70_000];
            v[0] = 1;
            v[65_535] = 2;
            v[65_536] = 3;
            v[69_999] = 4;
            v
        },
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("edge-{idx}.bin");
        let src = layout.personal_dir.join(&name);
        let dst = dir.path().join(format!("direct-{name}"));
        fs::write(&src, &payload).unwrap();
        let meta = fs::metadata(&src).unwrap();
        copy_sparse_file(&src, &dst, meta.mode() & 0o7777).unwrap();
        assert_eq!(
            fs::read(&dst).unwrap(),
            payload,
            "direct copy mismatch for {name}"
        );
        expected_map.push((name, payload));
    }

    // 128 randomized sparse/dense/inline payloads verified through BOTH `copy_sparse_file` AND
    // full `create_snapshot` + `rollback_to_snapshot`.
    for case in 0..128usize {
        let len = match case % 4 {
            0 => rng.range(128),             // tiny / inline
            1 => 4096 + rng.range(4096),     // single-block / boundary
            2 => 65_536 + rng.range(16_384), // crosses 64 KiB CHUNK boundary
            _ => rng.range(16_384),
        };
        let mut expected = vec![0u8; len];
        let name = format!("rand-{case}.bin");
        let src = layout.personal_dir.join(&name);
        let mut f = File::create(&src).unwrap();
        f.set_len(len as u64).unwrap();
        if len > 0 && case % 7 != 0 {
            let writes = 1 + rng.range(5);
            for _ in 0..writes {
                let off = rng.range(len);
                let span = (1 + rng.range(128)).min(len - off);
                let mut buf = vec![0u8; span];
                for b in &mut buf {
                    *b = (rng.next() & 0xFF) as u8;
                }
                f.seek(SeekFrom::Start(off as u64)).unwrap();
                f.write_all(&buf).unwrap();
                expected[off..off + span].copy_from_slice(&buf);
            }
        }
        drop(f);

        let dst = dir.path().join(format!("copy-{name}"));
        let meta = fs::metadata(&src).unwrap();
        copy_sparse_file(&src, &dst, meta.mode() & 0o7777).unwrap();
        assert_eq!(
            fs::read(&dst).unwrap(),
            expected,
            "copy_sparse_file mismatch on case {case}"
        );
        expected_map.push((name, expected));
    }

    layout.create_snapshot("snap-proptest", None).unwrap();
    for (name, _) in &expected_map {
        fs::write(layout.personal_dir.join(name), b"corrupted").unwrap();
    }
    layout.rollback_to_snapshot("snap-proptest").unwrap();
    for (name, expected) in &expected_map {
        assert_eq!(
            fs::read(layout.personal_dir.join(name)).unwrap(),
            *expected,
            "snapshot rollback byte mismatch for {name}"
        );
    }
}

#[test]
fn rollback_and_reset_clean_up_retired_trees_with_read_only_directories() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let layout = WorkstationDiskLayout::from_root(dir.path().join("ws-readonly-dir"));
    layout.ensure_provisioned(MIN_DISK_SIZE_BYTES).unwrap();

    // Populate a Go-module-style read-only (`0o555`) directory containing a `0o444` file.
    let ro_dir = layout.personal_dir.join("pkg/mod/v1");
    let ro_file = ro_dir.join("lib.go");
    fs::create_dir_all(&ro_dir).unwrap();
    fs::write(&ro_file, b"package v1\n").unwrap();
    fs::set_permissions(&ro_file, fs::Permissions::from_mode(0o444)).unwrap();
    fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();

    layout.create_snapshot("snap-ro", None).unwrap();

    // Add a second read-only (`0o555`) directory after snapshot so rollback must retire it.
    let retired_ro_dir = layout.personal_dir.join("pkg/mod/v2");
    let retired_ro_file = retired_ro_dir.join("v2.go");
    fs::create_dir_all(&retired_ro_dir).unwrap();
    fs::write(&retired_ro_file, b"package v2\n").unwrap();
    fs::set_permissions(&retired_ro_file, fs::Permissions::from_mode(0o444)).unwrap();
    fs::set_permissions(&retired_ro_dir, fs::Permissions::from_mode(0o555)).unwrap();

    // Rollback MUST restore `v1` AND remove the retired `staging/old-*` tree completely.
    layout.rollback_to_snapshot("snap-ro").unwrap();
    assert!(!retired_ro_dir.exists());
    assert_eq!(fs::read(&ro_file).unwrap(), b"package v1\n");
    assert_eq!(mode_bits(&ro_dir), 0o555);
    assert_eq!(
        fs::read_dir(&layout.staging_dir).unwrap().count(),
        0,
        "rollback must not leave orphaned staging/old-* directories behind"
    );

    // Reset with `purge_snapshots = true` MUST also clean up both active and snapshot `0o555` dirs.
    layout.reset_disk(MIN_DISK_SIZE_BYTES, true).unwrap();
    assert!(!ro_dir.exists());
    assert_eq!(fs::read_dir(&layout.staging_dir).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&layout.snapshots_dir).unwrap().count(), 0);
}

#[test]
fn libkrun_bootstrap_configures_tsi_inet_networking_only_when_network_enabled() {
    use std::path::PathBuf;

    use super::substrate::VmLaunchSpec;
    use super::substrate_linux::LibkrunKvmSubstrate;
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("mock-krun.so");
    let record = dir.path().join("calls");
    assert!(
        std::process::Command::new("cc")
            .args([
                "-shared",
                "-fPIC",
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/src/workstation_vm/mock_krun.c"
                ),
                "-o"
            ])
            .arg(&fake)
            .status()
            .unwrap()
            .success()
    );
    let library = std::ffi::CString::new(fake.as_os_str().as_bytes()).unwrap();

    let make_spec = |network_enabled: bool, ap_sock: Option<&str>| VmLaunchSpec {
        workstation_name: "net-box".to_string(),
        workstation_root: PathBuf::from("/ws"),
        vm_id: "alan-ws-net-box".to_string(),
        runtime_dir: PathBuf::from("/rt"),
        disk_image_path: PathBuf::from("/ws/disk/image/private.img"),
        personal_dir: PathBuf::from("/ws/disk/data/personal"),
        cache_dir: PathBuf::from("/ws/disk/data/cache"),
        browser_profile_dir: PathBuf::from("/ws/disk/data/browser-profile"),
        rootfs_dir: PathBuf::from("/ws/disk/data/rootfs"),
        projection_ap_socket: ap_sock.map(PathBuf::from),
        projection_mount_point: ap_sock.map(|_| "/mnt/workstation".to_string()),
        cpus: 2,
        memory_mib: 2048,
        network_enabled,
    };

    let run_native = |spec: &VmLaunchSpec| -> (Vec<String>, Vec<serde_json::Value>) {
        let mut args = LibkrunKvmSubstrate::build_unshare_launch_args(spec).unwrap();
        let idx = args
            .iter()
            .position(|a| a == "--alan-krun-child")
            .expect("VMM child");
        assert_eq!(args[idx + 1], "workstation");
        assert_eq!(args[idx + 2], spec.rootfs_dir);
        args[idx + 2] = record.clone().into_os_string();
        crate::krun::run(&library, &args[idx + 1..]).unwrap();
        let calls: Vec<serde_json::Value> = std::fs::read_to_string(&record)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(calls.iter().filter(|c| c[0] == "mount").count(), 3);
        assert!(
            calls
                .iter()
                .any(|c| c[0] == "krun_set_exec" && c[1][1] == "/sbin/alan/busybox")
        );
        (
            args.iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
            calls,
        )
    };
    crate::krun::run(
        &library,
        &[
            "cow".into(),
            record.clone().into_os_string(),
            "/rt/ap.sock".into(),
        ],
    )
    .unwrap();
    let cow = std::fs::read_to_string(&record).unwrap();
    assert!(cow.contains("/bin/busybox") && cow.contains("--vsock") && !cow.contains("mount"));

    // 1. Offline without projection: `--net` present, NO `krun_add_vsock`, mode `--offline`.
    let (args_off, calls_off) = run_native(&make_spec(false, None));
    assert!(args_off.iter().any(|a| a == "--net"));
    assert!(!calls_off.iter().any(|c| c[0] == "krun_add_vsock"));
    assert!(
        calls_off
            .iter()
            .any(|c| c[0] == "krun_set_exec" && c[1][2][2] == "--offline")
    );

    // 2. Offline with projection: `--net` present, `krun_add_vsock(ctx, 0)` + port 9100 + `--vsock`.
    let (args_off_p, calls_off_p) = run_native(&make_spec(false, Some("/rt/ap.sock")));
    assert!(args_off_p.iter().any(|a| a == "--net"));
    assert!(
        calls_off_p
            .iter()
            .any(|c| c[0] == "krun_add_vsock" && c[1][1] == 0)
    );
    assert!(
        calls_off_p
            .iter()
            .any(|c| c[0] == "krun_add_vsock_port" && c[1][1] == 9100)
    );
    assert!(
        calls_off_p
            .iter()
            .any(|c| c[0] == "krun_set_exec" && c[1][2][2] == "--vsock")
    );

    // 3. Network enabled without projection: `--net` omitted, `krun_add_vsock(ctx, 1)` (TSI INET only).
    let (args_net, calls_net) = run_native(&make_spec(true, None));
    assert!(!args_net.iter().any(|a| a == "--net"));
    assert!(
        calls_net
            .iter()
            .any(|c| c[0] == "krun_add_vsock" && c[1][1] == 1)
    );
    assert!(!calls_net.iter().any(|c| c[0] == "krun_add_vsock_port"));
    assert!(
        calls_net
            .iter()
            .any(|c| c[0] == "krun_set_exec" && c[1][2][2] == "--offline")
    );

    // 4. Network enabled with projection: `--net` omitted, `krun_add_vsock(ctx, 1)` + port 9100 + `--vsock`.
    let (args_net_p, calls_net_p) = run_native(&make_spec(true, Some("/rt/ap.sock")));
    assert!(!args_net_p.iter().any(|a| a == "--net"));
    assert!(
        calls_net_p
            .iter()
            .any(|c| c[0] == "krun_add_vsock" && c[1][1] == 1)
    );
    assert!(
        calls_net_p
            .iter()
            .any(|c| c[0] == "krun_add_vsock_port" && c[1][1] == 9100)
    );
    assert!(
        calls_net_p
            .iter()
            .any(|c| c[0] == "krun_set_exec" && c[1][2][2] == "--vsock")
    );
}

#[tokio::test]
async fn workstation_mount_adapter_exempts_personal_root_under_system_store_while_denying_siblings()
{
    use std::path::PathBuf;
    use std::sync::Arc;

    use alan_agent_engine::tools::{
        PROTECTED_SUBPATHS, SandboxSpec, ToolExecutionAuthority, ToolExecutionBinding,
    };
    use alan_hostfs::{HostDirAccess, HostDirFs, HostDirPolicy};
    use alan_kernel::{LiveNamespace, Namespace, Pid};
    use alan_service_manager::{HostMountAccess, HostMountService};

    use super::mount_adapter::{WorkstationHostMountExportAdapter, WorkstationMountExport};

    // Simulate canonical macOS/Linux System Store layout under excluded `Library`/`System Store`.
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let fake_home = dunce::canonicalize(dir.path()).unwrap().join("home");
    let library_dir = fake_home.join("Library");
    let system_store = library_dir.join("Application Support/Alan/System Store");
    let personal_dir = system_store.join("workstations/default/disk/data/personal");
    let sibling_secret = system_store.join("other-store-secret.txt");
    let keychain_secret = library_dir.join("Keychains/login.keychain");
    let project_dir = fake_home.join("Developer/demo");
    fs::create_dir_all(&personal_dir).unwrap();
    fs::create_dir_all(keychain_secret.parent().unwrap()).unwrap();
    fs::create_dir_all(&project_dir).unwrap();
    fs::write(personal_dir.join("notes.md"), "personal-vm-note").unwrap();
    fs::write(personal_dir.join(".env"), "API_KEY=secret").unwrap();
    fs::write(&sibling_secret, "sibling-store-data").unwrap();
    fs::write(&keychain_secret, "keychain-bytes").unwrap();
    fs::write(project_dir.join("readme.md"), "host-project-doc").unwrap();

    let mut denylist = SandboxSpec::sensitive_read_denylist_for_home(&fake_home);
    denylist.push(system_store.clone());

    let personal_fs =
        Arc::new(HostDirFs::new(personal_dir.clone(), HostDirAccess::ReadWrite).unwrap());
    let proj_policy = HostDirPolicy::for_host_mount(&fake_home, &denylist, PROTECTED_SUBPATHS);
    let proj_fs = Arc::new(
        HostDirFs::new(fake_home.clone(), HostDirAccess::ReadOnly)
            .unwrap()
            .with_policy(proj_policy),
    );

    let service = HostMountService::new(Arc::new(WorkstationHostMountExportAdapter));
    let pid = Pid::new(401);
    service.register_process(pid, LiveNamespace::new(Namespace::new()));
    service
        .grant_direct_with_scopes(
            pid,
            "workstation-personal".to_string(),
            "Workstation Personal".to_string(),
            "/mnt/personal".to_string(),
            HostMountAccess::ReadWrite,
            Arc::new(WorkstationMountExport::personal(
                personal_fs,
                personal_dir.clone(),
            )),
            "workstation-vm",
            Vec::new(),
        )
        .unwrap();
    service
        .grant_direct_with_scopes(
            pid,
            "workstation-host-projection".to_string(),
            "Workstation Host Projection".to_string(),
            "/mnt/workstation".to_string(),
            HostMountAccess::ReadOnly,
            Arc::new(WorkstationMountExport::host_projection(
                proj_fs,
                fake_home.clone(),
                denylist,
            )),
            "workstation-vm",
            Vec::new(),
        )
        .unwrap();

    let binding = ToolExecutionBinding::awaiting_host_projection(
        PathBuf::from("/mnt/personal"),
        dir.path().join("scratch"),
    );
    let reconciled = service.reconcile(pid.as_u64(), binding).unwrap();
    let adapter = reconciled.adapter().expect("adapter installed");
    let sandbox = adapter.sandbox().unwrap();

    // Native tools (`grep`/`glob`) resolve `/mnt/personal` and read/list it despite `~/Library` + `System Store` denials.
    let resolved_note = adapter
        .resolve_path(Path::new("/mnt/personal"), Path::new("notes.md"))
        .unwrap();
    assert_eq!(resolved_note, personal_dir.join("notes.md"));
    assert_eq!(
        sandbox.read_string(&resolved_note).await.unwrap(),
        "personal-vm-note"
    );
    let entries = sandbox.list_dir(&personal_dir).await.unwrap();
    assert!(entries.iter().any(|e| e.file_name() == "notes.md"));

    // Layer 2 secrets inside `/mnt/personal` MUST remain redacted for Sandbox::read_string.
    assert!(
        sandbox
            .read_string(&personal_dir.join(".env"))
            .await
            .is_err()
    );
    // Sibling System Store & ~/Library paths MUST remain denied even though personal_dir is exempted.
    assert!(sandbox.read_string(&sibling_secret).await.is_err());
    assert!(sandbox.read_string(&keychain_secret).await.is_err());
    assert!(sandbox.list_dir(&system_store).await.is_err());
    // Accessing excluded `Library` via `/mnt/workstation` fails closed at resolve_path too.
    assert!(
        adapter
            .resolve_path(
                Path::new("/"),
                Path::new("/mnt/workstation/Library/Keychains/login.keychain")
            )
            .is_err()
    );
    // Symlink inside `$HOME` pointing to a Layer 1 excluded subtree (`$HOME/link -> $HOME/Library`)
    // MUST fail closed in BOTH `resolve_directory` and `resolve_path` after canonicalization!
    let ssh_dir = fake_home.join(".ssh");
    fs::create_dir_all(&ssh_dir).unwrap();
    fs::write(ssh_dir.join("id_ed25519"), "PRIVATE-SSH-KEY").unwrap();
    std::os::unix::fs::symlink(&library_dir, fake_home.join("link-lib")).unwrap();
    std::os::unix::fs::symlink(&keychain_secret, fake_home.join("link-keychain")).unwrap();
    assert!(
        adapter
            .resolve_directory(Path::new("/"), Path::new("/mnt/workstation/link-lib"))
            .is_err(),
        "resolve_directory must block symlink into Layer 1 excluded subtree"
    );
    assert!(
        adapter
            .resolve_path(
                Path::new("/"),
                Path::new("/mnt/workstation/link-lib/Keychains/login.keychain")
            )
            .is_err(),
        "resolve_path must block traversal through symlink into Layer 1 excluded subtree"
    );
    assert!(
        adapter
            .resolve_path(Path::new("/"), Path::new("/mnt/workstation/link-keychain"))
            .is_err(),
        "resolve_path must block direct file symlink into Layer 1 excluded subtree"
    );
    // Dangling symlinks targeting Layer 1 excluded paths (e.g. `$HOME/dangling-ssh -> $HOME/Library/Keychains/new.keychain`),
    // escaping `mount.host_root` (`$HOME/dangling-escape -> /etc/nonexistent-secret`), or looping MUST fail closed!
    std::os::unix::fs::symlink(
        library_dir.join("Keychains/nonexistent.keychain"),
        fake_home.join("dangling-lib"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        ssh_dir.join("authorized_keys"),
        fake_home.join("dangling-ssh"),
    )
    .unwrap();
    std::os::unix::fs::symlink(".ssh/authorized_keys", fake_home.join("rel-dangling-ssh")).unwrap();
    std::os::unix::fs::symlink(
        "/etc/nonexistent-alan-secret",
        fake_home.join("dangling-escape"),
    )
    .unwrap();
    std::os::unix::fs::symlink(fake_home.join("loop-b"), fake_home.join("loop-a")).unwrap();
    std::os::unix::fs::symlink(fake_home.join("loop-a"), fake_home.join("loop-b")).unwrap();
    for blocked in [
        "/mnt/workstation/dangling-lib",
        "/mnt/workstation/dangling-ssh",
        "/mnt/workstation/rel-dangling-ssh",
        "/mnt/workstation/dangling-escape",
        "/mnt/workstation/loop-a",
    ] {
        assert!(
            adapter
                .resolve_path(Path::new("/"), Path::new(blocked))
                .is_err(),
            "dangling/escaping/looping symlink `{blocked}` must fail closed"
        );
    }
    // Ordinary non-sensitive Host files under `/mnt/workstation` stay readable.
    assert_eq!(
        sandbox
            .read_string(&project_dir.join("readme.md"))
            .await
            .unwrap(),
        "host-project-doc"
    );
}

#[test]
fn missing_active_disk_is_not_a_new_workstation() {
    use super::disk::{MIN_DISK_SIZE_BYTES, WorkstationDiskLayout};
    let root = tempfile::tempdir().unwrap();
    let disk = WorkstationDiskLayout::from_root(root.path().join("ws"));
    let _guard = disk.try_acquire_lock().unwrap();
    disk.ensure_provisioned(MIN_DISK_SIZE_BYTES).unwrap();
    std::fs::write(disk.personal_dir.join("marker"), "original").unwrap();
    let old = disk.staging_dir.join("old-interrupted");
    std::fs::rename(&disk.disk_dir, &old).unwrap();
    for _ in 0..2 {
        assert!(disk.ensure_provisioned(MIN_DISK_SIZE_BYTES).is_err());
        assert!(!disk.disk_dir.exists());
        assert_eq!(
            std::fs::read(old.join("data/personal/marker")).unwrap(),
            b"original"
        );
    }
    std::fs::rename(old, &disk.disk_dir).unwrap();
    std::fs::remove_file(&disk.image_path).unwrap();
    assert!(disk.ensure_provisioned(MIN_DISK_SIZE_BYTES).is_err());
    assert!(!disk.image_path.exists());
}
