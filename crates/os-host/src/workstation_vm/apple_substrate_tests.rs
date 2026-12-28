//! Behavior-driven tests for Apple Silicon `apple/container` persistent rootfs planning,
//! controlled-init overlay restoration, and fail-closed capability dropping.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::sync::Arc;
use std::time::Duration;

use crate::paths::SystemStorePaths;

use super::WorkstationVmManager;
use super::apple_scripts::{
    APPLE_CAPTURE_OVERLAY_SH, APPLE_RESTORE_ROOTFS_FN_SH, apple_controlled_init_no_proj_sh,
    apple_controlled_init_with_proj_sh, build_apple_capability_free_loop_script,
    build_apple_create_args,
};
use super::simulated_substrate::SimulatedVmSubstrate;
use super::substrate::VmLaunchSpec;
use super::substrate_apple::{
    AppleContainerFingerprint, AppleContainerSubstrate, AppleInstanceMeta, AppleStartPlan,
    apple_container_start_plan, invalidate_apple_container_generation,
    invalidate_apple_rootfs_capture_freshness,
};
use super::substrate_linux::{FramedGuestChannel, LIBKRUN_GUEST_BOOT_SH};

#[test]
fn apple_container_start_plan_preserves_existing_container_and_restores_overlay_after_rollback() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let ws_root = dir.path().join("ws");
    let rootfs = ws_root.join("disk/data/rootfs");
    fs::create_dir_all(&rootfs).unwrap();

    let spec = VmLaunchSpec {
        workstation_name: "box".to_string(),
        workstation_root: ws_root.clone(),
        vm_id: "alan-ws-box".to_string(),
        runtime_dir: dir.path().join("rt"),
        disk_image_path: ws_root.join("disk/image/private.img"),
        personal_dir: ws_root.join("disk/data/personal"),
        cache_dir: ws_root.join("disk/data/cache"),
        browser_profile_dir: ws_root.join("disk/data/browser-profile"),
        rootfs_dir: rootfs.clone(),
        projection_ap_socket: None,
        projection_mount_point: None,
        cpus: 2,
        memory_mib: 2048,
        network_enabled: false,
    };
    let fp = AppleContainerFingerprint::from_spec(&spec, "img@sha256:aaa");

    // 1. Fresh workstation with no container and no overlay -> RecreateFresh.
    assert_eq!(
        apple_container_start_plan(&ws_root, &rootfs, &fp, false),
        AppleStartPlan::RecreateFresh
    );

    // 2. Existing container with matching generation + fingerprint -> ReuseExisting (never deletes!).
    let gen_id = uuid::Uuid::new_v4();
    fs::write(
        rootfs.join(".alan-apple-instance.json"),
        serde_json::to_vec(&AppleInstanceMeta {
            generation: gen_id,
            fingerprint: fp.clone(),
        })
        .unwrap(),
    )
    .unwrap();
    fs::write(ws_root.join(".alan-apple-gen"), format!("{gen_id}\n")).unwrap();
    fs::write(rootfs.join("rootfs-overlay.tar"), b"tar-bytes").unwrap();
    assert_eq!(
        apple_container_start_plan(&ws_root, &rootfs, &fp, true),
        AppleStartPlan::ReuseExisting
    );

    // 3. Config change (e.g. CPUs 2 -> 4) -> capture existing overlay before recreating.
    let mut resized_spec = spec;
    resized_spec.cpus = 4;
    let resized_fp = AppleContainerFingerprint::from_spec(&resized_spec, "img@sha256:aaa");
    assert_eq!(
        apple_container_start_plan(&ws_root, &rootfs, &resized_fp, true),
        AppleStartPlan::RecreateAndRestoreOverlay {
            capture_existing_before_delete: true
        }
    );

    // 4. Rollback invalidates `.alan-apple-gen` -> recreate container & restore snapshotted overlay.
    invalidate_apple_container_generation(&ws_root).unwrap();
    assert_eq!(
        apple_container_start_plan(&ws_root, &rootfs, &fp, true),
        AppleStartPlan::RecreateAndRestoreOverlay {
            capture_existing_before_delete: false
        }
    );

    // 5. Protocol-version bump (e.g. v2 container before `/mnt/personal` mount) -> capture & recreate.
    let mut legacy_v2_fp = fp.clone();
    legacy_v2_fp.init_protocol_version = 2;
    fs::write(
        rootfs.join(".alan-apple-instance.json"),
        serde_json::to_vec(&AppleInstanceMeta {
            generation: gen_id,
            fingerprint: legacy_v2_fp,
        })
        .unwrap(),
    )
    .unwrap();
    fs::write(ws_root.join(".alan-apple-gen"), format!("{gen_id}\n")).unwrap();
    assert_eq!(
        apple_container_start_plan(&ws_root, &rootfs, &fp, true),
        AppleStartPlan::RecreateAndRestoreOverlay {
            capture_existing_before_delete: true
        }
    );
}

#[test]
fn apple_container_create_args_enforce_controlled_init_and_capability_drop() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let ws_root = dir.path().join("ws");
    let rootfs = ws_root.join("disk/data/rootfs");
    let helper_dir = dir.path().join("rt/guest-bin");
    let ap_sock = dir.path().join("rt/projection.ap.sock");
    fs::create_dir_all(&rootfs).unwrap();

    let mut spec = VmLaunchSpec {
        workstation_name: "box".to_string(),
        workstation_root: ws_root.clone(),
        vm_id: "alan-ws-box".to_string(),
        runtime_dir: dir.path().join("rt"),
        disk_image_path: ws_root.join("disk/image/private.img"),
        personal_dir: ws_root.join("disk/data/personal"),
        cache_dir: ws_root.join("disk/data/cache"),
        browser_profile_dir: ws_root.join("disk/data/browser-profile"),
        rootfs_dir: rootfs.clone(),
        projection_ap_socket: None,
        projection_mount_point: None,
        cpus: 2,
        memory_mib: 2048,
        network_enabled: false,
    };

    // Without Host projection: `--cap-drop ALL` + ONLY controlled-init caps (no CAP_SYS_ADMIN),
    // `--interactive`, read-only `/var/lib/alan-rootfs`, restore before `setpriv` cap drop.
    let no_proj_args = build_apple_create_args(&spec, "img@sha256:aaa", None).unwrap();
    assert!(no_proj_args.contains(&"--interactive".to_string()));
    assert!(
        no_proj_args
            .windows(2)
            .any(|w| w[0] == "--cap-drop" && w[1] == "ALL")
    );
    for cap in [
        "CAP_CHOWN",
        "CAP_FOWNER",
        "CAP_DAC_OVERRIDE",
        "CAP_DAC_READ_SEARCH",
        "CAP_SETPCAP",
        "CAP_SETUID",
        "CAP_SETGID",
    ] {
        assert!(
            no_proj_args
                .windows(2)
                .any(|w| w[0] == "--cap-add" && w[1] == cap),
            "missing controlled-init capability {cap}"
        );
    }
    assert!(
        !no_proj_args.contains(&"CAP_SYS_ADMIN".to_string()),
        "CAP_SYS_ADMIN must not be granted without a Host projection"
    );
    assert!(
        no_proj_args.contains(&format!(
            "type=bind,source={},target=/var/lib/alan-rootfs,readonly",
            rootfs.display()
        )),
        "rootfs metadata volume must be mounted read-only inside the guest"
    );
    let no_proj_init = apple_controlled_init_no_proj_sh();
    let init_idx = no_proj_args
        .iter()
        .position(|a| a == &no_proj_init)
        .expect("controlled init script");
    let inner_loop = &no_proj_args[init_idx + 2];
    let restore_pos = no_proj_init
        .find("restore_rootfs /var/lib/alan-rootfs /")
        .expect("restore_rootfs invocation");
    assert!(
        no_proj_init.contains("tar --numeric-owner -xpf \"$archive\" -C \"$target_root\"")
            && !no_proj_init.contains("--unlink-first"),
        "must preserve populated dirs on tar restore without --unlink-first"
    );
    assert!(
        no_proj_init.contains("migrate_writable_volume \"$d\" 65534 65534")
            && no_proj_init.contains("chmod a+rwx \"$vol\""),
        "non-projection init must recursively migrate volume ownership and fall back to chmod if VirtioFS rejects or ignores chown"
    );
    let drop_pos = no_proj_init
        .find("exec setpriv --reuid=65534 --regid=65534 --clear-groups --bounding-set=-all --inh-caps=-all --ambient-caps=-all --no-new-privs")
        .expect("setpriv uid/gid + cap drop");
    assert!(
        restore_pos < drop_pos,
        "rootfs metadata restore must execute before dropping capabilities"
    );
    assert!(
        no_proj_args.contains(&format!("{}:/mnt/personal", spec.personal_dir.display())),
        "non-projection Apple VM must mount personal storage at /mnt/personal as well as /personal"
    );
    assert!(inner_loop.contains("^CapEff:[[:space:]]*0*$"));
    assert!(inner_loop.contains("^CapBnd:[[:space:]]*0*$"));
    assert!(inner_loop.contains("^NoNewPrivs:[[:space:]]*1$"));
    assert!(inner_loop.contains("running as uid 0"));
    assert!(inner_loop.contains("running as gid 0"));
    assert!(inner_loop.contains("/mnt/personal"));

    // Linux KVM boot script exposes `/mnt/personal` in both offline and projected (`--vsock`) modes,
    // waiting for Guest FUSE on `/mnt` in `/proc/mounts` before binding `/personal`.
    assert!(
        LIBKRUN_GUEST_BOOT_SH.contains("mount -t virtiofs personal /mnt/personal")
            && LIBKRUN_GUEST_BOOT_SH.contains("grep -q '^[^ ]* /mnt fuse' /proc/mounts")
            && LIBKRUN_GUEST_BOOT_SH.contains("mount --bind /personal /mnt/personal"),
        "Linux KVM boot script must wait for Guest FUSE on /mnt before binding /mnt/personal"
    );

    // With Host projection: adds `CAP_SYS_ADMIN`, spawns bounded init bind-mount helper for
    // `/mnt/personal` over Guest FUSE `/mnt`, and delegates capability drop to `/opt/alan/mount`.
    spec.projection_ap_socket = Some(ap_sock);
    spec.projection_mount_point = Some("/mnt/workstation".to_string());
    let proj_args = build_apple_create_args(&spec, "img@sha256:aaa", Some(&helper_dir)).unwrap();
    assert!(
        !proj_args.contains(&format!("{}:/mnt/personal", spec.personal_dir.display())),
        "projected Apple VM bind-mounts /mnt/personal onto Guest FUSE /mnt rather than a shadowed VirtioFS bind"
    );
    let with_proj_init = apple_controlled_init_with_proj_sh();
    assert!(with_proj_init.contains("grep -q \"^[^ ]* /mnt fuse\" /proc/mounts"));
    assert!(with_proj_init.contains("mount --bind /personal /mnt/personal"));
    assert!(with_proj_init.contains(
        "setpriv --reuid=65534 --regid=65534 --clear-groups --bounding-set=-all,+sys_admin --inh-caps=-all,+sys_admin --ambient-caps=-all,+sys_admin -- /bin/sh -c"
    ));
    assert!(
        with_proj_init.contains("migrate_writable_volume \"$d\" 65534 65534")
            && with_proj_init.contains("chmod a+rwx \"$vol\"")
    );
    assert!(with_proj_init.contains("ALAN_MOUNT_HELPER_PID"));
    assert!(
        proj_args
            .windows(2)
            .any(|w| w[0] == "--cap-add" && w[1] == "CAP_SYS_ADMIN")
    );
    assert!(proj_args.contains(&with_proj_init));
    let proj_restore_pos = with_proj_init
        .find("restore_rootfs /var/lib/alan-rootfs /")
        .expect("restore_rootfs invocation");
    let proj_mount_pos = with_proj_init
        .find("exec setpriv --reuid=65534 --regid=65534 --clear-groups --bounding-set=-all,+sys_admin,+setpcap --inh-caps=-all,+sys_admin,+setpcap --ambient-caps=-all,+sys_admin,+setpcap -- /opt/alan/mount \"$1\"")
        .expect("non-root setpriv + alan-guest-mount exec");
    assert!(proj_restore_pos < proj_mount_pos);

    // Capture script archives the complete persistent rootfs (`--one-file-system`, `-cpf - .`)
    // so `/usr/bin`, `/usr/lib`, `/bin`, and `/var/lib/dpkg` stay consistent, while excluding
    // virtual filesystems, runtime `/etc` bind mounts, `/opt/alan`, and separately managed mounts.
    for required in [
        "--one-file-system",
        "--numeric-owner",
        "-cpf - .",
        "--exclude=./proc",
        "--exclude=./sys",
        "--exclude=./dev",
        "--exclude=./run",
        "--exclude=./tmp",
        "--exclude=./mnt",
        "--exclude=./agent",
        "--exclude=./personal",
        "--exclude=./opt/alan",
        "--exclude=./var/lib/alan-cache",
        "--exclude=./var/lib/alan-browser-profile",
        "--exclude=./var/lib/alan-rootfs",
        "--exclude=./var/lib/alan-disk",
        "--exclude=./etc/resolv.conf",
        "--exclude=./etc/hosts",
        "--exclude=./etc/hostname",
        "--exclude=./etc/mtab",
    ] {
        assert!(
            APPLE_CAPTURE_OVERLAY_SH.contains(required),
            "capture script missing `{required}`"
        );
    }
}

#[tokio::test]
async fn apple_capture_before_delete_aborts_on_failure_and_commits_atomically_on_success() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let rootfs = dir.path().join("rootfs");
    fs::create_dir_all(&rootfs).unwrap();
    let existing_archive = rootfs.join("rootfs-overlay.tar");
    fs::write(&existing_archive, b"previous-good-archive").unwrap();

    // Fake `container` CLI that fails rootfs capture (e.g. ENOSPC / non-zero tar exit).
    let fail_cli = dir.path().join("fake-container-fail");
    fs::write(
        &fail_cli,
        r#"#!/bin/sh
case "$1" in
  stop|kill) exit 0 ;;
  start) sleep 30; exit 0 ;;
  exec)
    if [ "$5" = "true" ]; then exit 0; fi
    echo "tar: write error: No space left on device" >&2
    exit 28
    ;;
esac
exit 1
"#,
    )
    .unwrap();
    fs::set_permissions(&fail_cli, fs::Permissions::from_mode(0o755)).unwrap();

    let err = AppleContainerSubstrate::capture_existing_container_before_delete(
        &fail_cli,
        "alan-ws-test",
        &rootfs,
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("aborting replacement"),
        "expected replacement-abort error, got {err:#}"
    );
    // Previous committed archive must remain intact and zero staged temp files left behind.
    assert_eq!(
        fs::read(&existing_archive).unwrap(),
        b"previous-good-archive"
    );
    let leftovers: Vec<_> = fs::read_dir(&rootfs)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(leftovers, vec!["rootfs-overlay.tar"]);

    // Fake `container` CLI that succeeds and streams a new rootfs archive.
    let ok_cli = dir.path().join("fake-container-ok");
    fs::write(
        &ok_cli,
        r#"#!/bin/sh
case "$1" in
  stop|kill) exit 0 ;;
  start) sleep 30; exit 0 ;;
  exec)
    if [ "$5" = "true" ]; then exit 0; fi
    printf 'fresh-complete-rootfs-archive'
    exit 0
    ;;
esac
exit 1
"#,
    )
    .unwrap();
    fs::set_permissions(&ok_cli, fs::Permissions::from_mode(0o755)).unwrap();

    AppleContainerSubstrate::capture_existing_container_before_delete(
        &ok_cli,
        "alan-ws-test",
        &rootfs,
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read(&existing_archive).unwrap(),
        b"fresh-complete-rootfs-archive"
    );
}

#[tokio::test]
async fn apple_controlled_init_restores_overlay_before_dropping_caps_and_fails_closed_if_caps_remain()
 {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let src_root = dir.path().join("src-root");
    let dst_root = dir.path().join("dst-root");
    let personal = dir.path().join("personal");
    let overlay_dir = dir.path().join("overlay");
    let mock_bin = dir.path().join("mock-bin");
    fs::create_dir_all(src_root.join("etc")).unwrap();
    fs::create_dir_all(&dst_root).unwrap();
    fs::create_dir_all(&personal).unwrap();
    fs::create_dir_all(&overlay_dir).unwrap();
    fs::create_dir_all(&mock_bin).unwrap();

    // Populate BOTH source rootfs (snapshot state where `/usr/bin/removed-base-bin` and
    // `/etc/obsolete.d/old.conf` were deleted, base directory `/opt/vendor` was replaced by a
    // symlink `-> /personal/vendor`, and base symlink `/opt/legacy` was replaced by a directory)
    // AND destination rootfs (simulating a populated base OCI container with conflicting path
    // types, an older `/usr/bin/tool` inode, and excluded runtime/managed mounts).
    for sub in ["etc", "opt", "usr/bin", "usr/lib", "var/lib/dpkg"] {
        fs::create_dir_all(src_root.join(sub)).unwrap();
        fs::create_dir_all(dst_root.join(sub)).unwrap();
    }
    fs::create_dir_all(src_root.join("opt/legacy")).unwrap();
    fs::write(src_root.join("opt/legacy/new-file"), "real-dir\n").unwrap();
    std::os::unix::fs::symlink("/personal/vendor", src_root.join("opt/vendor")).unwrap();

    fs::create_dir_all(dst_root.join("opt/vendor/sub")).unwrap();
    fs::write(dst_root.join("opt/vendor/sub/old-file"), "base-dir\n").unwrap();
    std::os::unix::fs::symlink("/nonexistent-legacy", dst_root.join("opt/legacy")).unwrap();
    fs::create_dir_all(dst_root.join("etc/obsolete.d")).unwrap();
    fs::create_dir_all(dst_root.join("personal")).unwrap();
    fs::create_dir_all(dst_root.join("var/lib/alan-rootfs")).unwrap();
    fs::write(src_root.join("etc/shadow-fixture"), "root:preserved\n").unwrap();
    fs::write(src_root.join("usr/bin/tool"), "#!/bin/sh\necho v2\n").unwrap();
    fs::write(src_root.join("usr/lib/libtool.so"), "v2-lib\n").unwrap();
    fs::write(src_root.join("var/lib/dpkg/status"), "Package: tool\n").unwrap();

    fs::write(dst_root.join("etc/shadow-fixture"), "root:base\n").unwrap();
    fs::write(
        dst_root.join("usr/bin/removed-base-bin"),
        "deleted-in-snap\n",
    )
    .unwrap();
    fs::write(dst_root.join("etc/obsolete.d/old.conf"), "deleted-dir\n").unwrap();
    fs::write(dst_root.join("etc/resolv.conf"), "nameserver 1.1.1.1\n").unwrap();
    fs::write(dst_root.join("personal/keep.txt"), "managed-volume\n").unwrap();
    fs::write(
        dst_root.join("var/lib/alan-rootfs/marker"),
        "managed-rootfs-mount\n",
    )
    .unwrap();
    let dst_tool = dst_root.join("usr/bin/tool");
    fs::write(&dst_tool, "#!/bin/sh\necho v1\n").unwrap();
    // Keep the previous inode open across `tar` extraction (mirroring a running binary)
    // so filesystems like ext4 cannot immediately recycle the unlinked inode number.
    let mut old_tool_handle = fs::File::open(&dst_tool).unwrap();
    let old_tool_inode = old_tool_handle.metadata().unwrap().ino();

    let archive_path = overlay_dir.join("rootfs-overlay.tar");
    let tar_status = std::process::Command::new("tar")
        .args(["-C"])
        .arg(&src_root)
        .args(["--one-file-system", "--numeric-owner", "-cpf"])
        .arg(&archive_path)
        .arg(".")
        .status()
        .unwrap();
    assert!(tar_status.success(), "create full test rootfs tar");
    fs::write(overlay_dir.join(".restore-pending"), b"restore\n").unwrap();

    // Simulate the controlled-init -> cap-drop transition: initially `CapEff` is non-zero
    // (privileged init), `tar -xpf` extracts while caps are active, then mock `setpriv` updates
    // `ALAN_PROC_STATUS_FILE` to all-zero caps + `NoNewPrivs: 1` before execing the inner loop.
    let status_file = dir.path().join("proc-status");
    let init_log = dir.path().join("init-order.log");
    let privileged_status = "Uid:\t0\t0\t0\t0\nGid:\t0\t0\t0\t0\nCapInh:\t0000000000000000\nCapPrm:\t000000000000010f\nCapEff:\t000000000000010f\nCapBnd:\t000000000000010f\nNoNewPrivs:\t0\n";
    fs::write(&status_file, privileged_status).unwrap();

    let mock_setpriv = mock_bin.join("setpriv");
    fs::write(
        &mock_setpriv,
        r#"#!/bin/sh
set -eu
printf 'setpriv-drop\n' >> "$INIT_LOG"
if [ "${MOCK_DROP_CAPS:-1}" = "1" ]; then
    uid_val="${MOCK_UID:-65534}"
    printf 'Uid:\t%s\t%s\t%s\t%s\nGid:\t%s\t%s\t%s\t%s\nCapInh:\t0000000000000000\nCapPrm:\t0000000000000000\nCapEff:\t0000000000000000\nCapBnd:\t0000000000000000\nNoNewPrivs:\t1\n' "$uid_val" "$uid_val" "$uid_val" "$uid_val" "$uid_val" "$uid_val" "$uid_val" "$uid_val" > "$ALAN_PROC_STATUS_FILE"
fi
while [ "$#" -gt 0 ]; do
    if [ "$1" = "--" ]; then shift; break; fi
    shift
done
exec "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&mock_setpriv, fs::Permissions::from_mode(0o755)).unwrap();

    let inner_loop = build_apple_capability_free_loop_script(None).unwrap();
    // Execute the exact production `APPLE_RESTORE_ROOTFS_FN_SH` helper verbatim!
    let test_init = format!(
        r#"set -eu
{restore_fn}
if [ -f '{overlay}/.restore-pending' ]; then
    grep -q '^CapEff:[[:space:]]*000000000000010f$' "$ALAN_PROC_STATUS_FILE"
    printf 'tar-restore-with-init-caps\n' >> "$INIT_LOG"
    restore_rootfs '{overlay}' '{dst}'
fi
exec '{setpriv}' --bounding-set=-all --inh-caps=-all --ambient-caps=-all --no-new-privs -- /bin/sh -c "$1"
"#,
        restore_fn = APPLE_RESTORE_ROOTFS_FN_SH,
        overlay = overlay_dir.display(),
        dst = dst_root.display(),
        setpriv = mock_setpriv.display()
    );

    let mut cmd = tokio::process::Command::new("/bin/sh");
    cmd.env("ALAN_GUEST_WORKDIR", &personal)
        .env("ALAN_GUEST_MNT_PERSONAL", &personal)
        .env("ALAN_PROC_STATUS_FILE", &status_file)
        .env("INIT_LOG", &init_log)
        .env("MOCK_DROP_CAPS", "1")
        .args(["-c", &test_init, "alan-init", &inner_loop]);
    let mut channel = FramedGuestChannel::spawn(cmd).await.unwrap();

    // Verify restore ran BEFORE capability drop onto the populated destination tree, replaced
    // `/usr/bin/tool` on a fresh inode, restored `/usr/lib/libtool.so` + `/var/lib/dpkg/status`,
    // pruned deleted base-image files/dirs (`/usr/bin/removed-base-bin`, `/etc/obsolete.d`),
    // preserved excluded runtime & managed mounts, and runs workloads capability-free.
    assert_eq!(
        fs::read_to_string(&init_log).unwrap(),
        "tar-restore-with-init-caps\nsetpriv-drop\n"
    );
    assert_eq!(
        fs::read_to_string(dst_root.join("etc/shadow-fixture")).unwrap(),
        "root:preserved\n"
    );
    assert_eq!(
        fs::read_to_string(&dst_tool).unwrap(),
        "#!/bin/sh\necho v2\n"
    );
    assert_ne!(
        fs::metadata(&dst_tool).unwrap().ino(),
        old_tool_inode,
        "default tar extraction must unlink-and-recreate existing files onto a fresh inode"
    );
    let mut old_bytes = String::new();
    std::io::Read::read_to_string(&mut old_tool_handle, &mut old_bytes).unwrap();
    assert_eq!(old_bytes, "#!/bin/sh\necho v1\n");
    drop(old_tool_handle);
    assert_eq!(
        fs::read_to_string(dst_root.join("usr/lib/libtool.so")).unwrap(),
        "v2-lib\n"
    );
    assert_eq!(
        fs::read_to_string(dst_root.join("var/lib/dpkg/status")).unwrap(),
        "Package: tool\n"
    );
    assert!(
        !dst_root.join("usr/bin/removed-base-bin").exists(),
        "deleted base-image binary must not be resurrected after restore"
    );
    assert!(
        !dst_root.join("etc/obsolete.d").exists(),
        "deleted base-image directory hierarchy must be pruned cleanly"
    );
    assert_eq!(
        fs::read_link(dst_root.join("opt/vendor")).unwrap(),
        std::path::PathBuf::from("/personal/vendor"),
        "nonempty base-image directory replaced by symlink must reconcile cleanly"
    );
    assert_eq!(
        fs::read_to_string(dst_root.join("opt/legacy/new-file")).unwrap(),
        "real-dir\n",
        "base-image symlink replaced by directory must reconcile cleanly"
    );
    assert_eq!(
        fs::read_to_string(dst_root.join("etc/resolv.conf")).unwrap(),
        "nameserver 1.1.1.1\n",
        "excluded runtime /etc/resolv.conf must be preserved"
    );
    assert_eq!(
        fs::read_to_string(dst_root.join("personal/keep.txt")).unwrap(),
        "managed-volume\n",
        "excluded /personal volume must be preserved"
    );
    assert_eq!(
        fs::read_to_string(dst_root.join("var/lib/alan-rootfs/marker")).unwrap(),
        "managed-rootfs-mount\n",
        "excluded /var/lib/alan-rootfs mount must be preserved"
    );
    let out = channel
        .exec(
            "apple-init-test",
            "grep '^NoNewPrivs:' \"$ALAN_PROC_STATUS_FILE\" && printf ok",
            Some(Duration::from_secs(5)),
        )
        .await
        .unwrap();
    assert_eq!(out.exit_code, 0);
    assert!(out.stdout.contains("NoNewPrivs:\t1"));
    assert!(out.stdout.ends_with("ok"));
    channel.kill_and_wait().await;

    // Fail-closed check: if capabilities are NOT dropped, boot MUST abort before readiness!
    fs::write(&status_file, privileged_status).unwrap();
    let mut fail_cmd = tokio::process::Command::new("/bin/sh");
    fail_cmd
        .env("ALAN_GUEST_WORKDIR", &personal)
        .env("ALAN_GUEST_MNT_PERSONAL", &personal)
        .env("ALAN_PROC_STATUS_FILE", &status_file)
        .env("INIT_LOG", &init_log)
        .env("MOCK_DROP_CAPS", "0")
        .args(["-c", &test_init, "alan-init", &inner_loop]);
    let err = match FramedGuestChannel::spawn(fail_cmd).await {
        Ok(mut ch) => {
            ch.kill_and_wait().await;
            panic!("boot must fail closed when capabilities remain set");
        }
        Err(err) => err,
    };
    assert!(
        err.to_string()
            .contains("workstation capability drop failed"),
        "expected fail-closed capability drop error, got {err:?}"
    );

    // Fail-closed check: even with zero caps + NoNewPrivs=1, remaining at UID 0 MUST abort boot!
    fs::write(&status_file, privileged_status).unwrap();
    let mut uid0_cmd = tokio::process::Command::new("/bin/sh");
    uid0_cmd
        .env("ALAN_GUEST_WORKDIR", &personal)
        .env("ALAN_GUEST_MNT_PERSONAL", &personal)
        .env("ALAN_PROC_STATUS_FILE", &status_file)
        .env("INIT_LOG", &init_log)
        .env("MOCK_DROP_CAPS", "1")
        .env("MOCK_UID", "0")
        .args(["-c", &test_init, "alan-init", &inner_loop]);
    let boot_err = match FramedGuestChannel::spawn(uid0_cmd).await {
        Ok(mut ch) => {
            ch.kill_and_wait().await;
            panic!("boot must fail closed when guest remains uid 0");
        }
        Err(err) => err,
    };
    assert!(
        boot_err
            .to_string()
            .contains("workstation privilege drop failed: running as uid 0"),
        "expected fail-closed uid 0 privilege-drop rejection"
    );
}

#[tokio::test]
async fn apple_failed_shutdown_capture_propagates_error_and_blocks_offline_snapshot() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let system_store = SystemStorePaths::from_root(&dir.path().join("system-store")).unwrap();
    let manager =
        WorkstationVmManager::with_substrate(system_store, Arc::new(SimulatedVmSubstrate::new()));
    let layout = manager.disk_layout("apple-box").unwrap();
    layout
        .ensure_provisioned(super::disk::MIN_DISK_SIZE_BYTES)
        .unwrap();

    // Simulate an active Apple container generation with an older archive from a prior run.
    let gen_id = uuid::Uuid::new_v4();
    fs::write(layout.root.join(".alan-apple-gen"), format!("{gen_id}\n")).unwrap();
    fs::write(
        layout.rootfs_dir.join("rootfs-overlay.tar"),
        b"stale-older-archive",
    )
    .unwrap();

    // 1. Shutdown capture fails (e.g. Host ENOSPC) -> `stop_session_with_cli` MUST stop the
    //    container AND propagate the capture error, AND offline `snapshot` MUST fail closed.
    let fail_cli = dir.path().join("fake-stop-fail");
    let stop_log = dir.path().join("stop-called");
    fs::write(
        &fail_cli,
        format!(
            r#"#!/bin/sh
case "$1" in
  stop) printf 'stopped\n' > '{}'; exit 0 ;;
  exec) echo "tar: No space left on device" >&2; exit 28 ;;
esac
exit 1
"#,
            stop_log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&fail_cli, fs::Permissions::from_mode(0o755)).unwrap();

    let stop_err = AppleContainerSubstrate::stop_session_with_cli(
        &fail_cli,
        "alan-ws-apple-box",
        &layout.root,
        &layout.rootfs_dir,
    )
    .await
    .unwrap_err();
    assert!(
        stop_err.to_string().contains("capture Apple container"),
        "shutdown must propagate capture failure, got {stop_err:#}"
    );
    assert!(stop_log.is_file(), "container stop must still execute");

    let snap_err = manager
        .snapshot("apple-box", "stale-snap", None)
        .unwrap_err();
    assert!(
        snap_err
            .to_string()
            .contains("Apple container rootfs archive is missing or stale"),
        "offline snapshot must fail closed after failed shutdown capture, got {snap_err:#}"
    );

    // 2. Clean shutdown capture succeeds -> marks generation captured and offline snapshot passes.
    let ok_cli = dir.path().join("fake-stop-ok");
    fs::write(
        &ok_cli,
        r#"#!/bin/sh
case "$1" in
  stop) exit 0 ;;
  exec) printf 'fresh-shutdown-rootfs-archive'; exit 0 ;;
esac
exit 1
"#,
    )
    .unwrap();
    fs::set_permissions(&ok_cli, fs::Permissions::from_mode(0o755)).unwrap();

    AppleContainerSubstrate::stop_session_with_cli(
        &ok_cli,
        "alan-ws-apple-box",
        &layout.root,
        &layout.rootfs_dir,
    )
    .await
    .unwrap();
    let rec = manager.snapshot("apple-box", "clean-snap", None).unwrap();
    assert_eq!(rec.id, "clean-snap");

    // 3. Re-booting / crashing without a clean capture clears freshness and blocks offline snapshot.
    invalidate_apple_rootfs_capture_freshness(&layout.root);
    assert!(
        manager
            .snapshot("apple-box", "post-crash-snap", None)
            .is_err()
    );
}

#[tokio::test]
async fn guarded_host_projection_reserves_mnt_personal_mountpoint_alongside_ro_workstation() {
    use alan_ap::{FileKind, ImportedFileServer, InProcessTransport};
    use alan_shell::Shell;
    use tokio::io::BufReader;
    use tokio::net::UnixStream;

    use super::host_projection::{
        GuardedHostProjection, HostProjectionConfig, ProjectionBridgeMode,
    };

    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let host_home = dir.path().join("host-home");
    fs::create_dir_all(host_home.join("repo")).unwrap();
    fs::write(host_home.join("repo/README.md"), "# Host\n").unwrap();
    fs::write(host_home.join("repo/.env"), "API_KEY=secret\n").unwrap();

    // Mounting a Host projection onto reserved `/mnt/personal` must fail closed.
    let bad_sock = dir.path().join("bad.sock");
    assert!(
        GuardedHostProjection::start(
            &HostProjectionConfig::read_only(&host_home)
                .with_mount_point("/mnt/personal")
                .with_denylist(Vec::new()),
            bad_sock,
            ProjectionBridgeMode::HostListen,
        )
        .is_err()
    );

    let sock = dir.path().join("proj.sock");
    let proj = GuardedHostProjection::start(
        &HostProjectionConfig::read_only(&host_home).with_denylist(Vec::new()),
        sock.clone(),
        ProjectionBridgeMode::HostListen,
    )
    .unwrap();

    let stream = UnixStream::connect(&sock).await.unwrap();
    let (r, w) = stream.into_split();
    let guest_ap = InProcessTransport::new(Arc::new(ImportedFileServer::new(BufReader::new(r), w)));
    let shell = Shell::new(guest_ap);

    // `/mnt/personal` is exported as a directory mountpoint under `/mnt` so guest init can
    // bind-mount full-POSIX VirtioFS `/personal` onto `/mnt/personal` after Guest FUSE mounts.
    let mnt_entries = shell.ls("/mnt").await.unwrap();
    assert!(mnt_entries.iter().any(|e| e == "personal"));
    assert!(mnt_entries.iter().any(|e| e == "workstation"));
    let personal_stat = shell.stat("/mnt/personal").await.unwrap();
    assert_eq!(personal_stat.qid.kind, FileKind::Dir);

    // `/mnt/workstation` remains strictly read-only and Secret-Guard-filtered.
    assert_eq!(
        shell.cat("/mnt/workstation/repo/README.md").await.unwrap(),
        b"# Host\n"
    );
    assert!(shell.cat("/mnt/workstation/repo/.env").await.is_err());
    assert!(
        shell
            .write("/mnt/workstation/repo/README.md", b"tamper")
            .await
            .is_err()
    );

    proj.revoke_and_stop().await;

    // Also exercise `ProjectionBridgeMode::HostConnect` (same-UID `peer_uid` check on outbound connect).
    // `GuardedHostProjection::start` cleans stale socket files first, so bind after `start` (matching
    // `apple/container --publish-socket` startup order).
    let connect_sock = dir.path().join("connect.sock");
    let connect_proj = GuardedHostProjection::start(
        &HostProjectionConfig::read_only(&host_home).with_denylist(Vec::new()),
        connect_sock.clone(),
        ProjectionBridgeMode::HostConnect,
    )
    .unwrap();
    let listener = tokio::net::UnixListener::bind(&connect_sock).unwrap();
    let (guest_stream, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
        .await
        .expect("HostConnect bridge dialed guest listener")
        .unwrap();
    let (gr, gw) = guest_stream.into_split();
    let guest_shell = Shell::new(InProcessTransport::new(Arc::new(ImportedFileServer::new(
        BufReader::new(gr),
        gw,
    ))));
    assert_eq!(
        guest_shell
            .cat("/mnt/workstation/repo/README.md")
            .await
            .unwrap(),
        b"# Host\n"
    );
    connect_proj.revoke_and_stop().await;
}

#[tokio::test]
async fn lock_free_kill_terminates_active_exec_and_loop_prefers_bash() {
    use super::substrate_linux::{LIBKRUN_GUEST_AGENT_LOOP_SH, kill_process_group_pid_sync};
    use std::sync::atomic::AtomicU32;

    assert!(LIBKRUN_GUEST_AGENT_LOOP_SH.contains("[ -x /bin/bash ]"));

    let mut cmd = tokio::process::Command::new("/bin/sh");
    cmd.env("ALAN_GUEST_WORKDIR", "/tmp")
        .args(["-c", LIBKRUN_GUEST_AGENT_LOOP_SH]);
    let ch = FramedGuestChannel::spawn(cmd).await.unwrap();
    let pid_slot = Arc::new(AtomicU32::new(ch.pid()));
    let session = Arc::new(tokio::sync::Mutex::new(ch));

    // When `/bin/bash` exists, bash syntax (`[[ ... ]]`) works in the framed loop.
    if std::path::Path::new("/bin/bash").is_file() {
        let out = session
            .lock()
            .await
            .exec(
                "bash-check",
                "[[ 2 -eq 2 ]] && printf bash-ok",
                Some(Duration::from_secs(5)),
            )
            .await
            .unwrap();
        assert_eq!(out.exit_code, 0);
        assert_eq!(out.stdout, "bash-ok");
    }

    // Hold the per-VM async mutex across a long-running `exec`, then kill lock-free via `AtomicU32`.
    let session_bg = Arc::clone(&session);
    let exec_task = tokio::spawn(async move {
        let mut guard = session_bg.lock().await;
        guard
            .exec("hang-vm", "sleep 30", Some(Duration::from_secs(60)))
            .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        session.try_lock().is_err(),
        "per-VM mutex should be held by active exec"
    );

    kill_process_group_pid_sync(&pid_slot);
    let res = tokio::time::timeout(Duration::from_secs(3), exec_task)
        .await
        .expect("lock-free process-group kill must unblock active exec immediately")
        .expect("exec task joined");
    assert!(res.is_err(), "killed exec must terminate with error");
}

#[tokio::test]
async fn apple_substrate_stop_completes_promptly_while_exec_holds_session_mutex() {
    use super::substrate::{VmBackendKind, VmInstanceHandle, VmSubstrate};
    use super::substrate_linux::LIBKRUN_GUEST_AGENT_LOOP_SH;

    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let ws_root = dir.path().join("ws-busy-stop");
    let rootfs = ws_root.join("disk/data/rootfs");
    fs::create_dir_all(&rootfs).unwrap();
    let gen_id = uuid::Uuid::new_v4();
    fs::write(ws_root.join(".alan-apple-gen"), format!("{gen_id}\n")).unwrap();

    let stop_marker = dir.path().join("container-stopped");
    let fake_cli = dir.path().join("fake-container-busy-stop");
    fs::write(
        &fake_cli,
        format!(
            r#"#!/bin/sh
case "$1" in
  exec) printf 'captured-while-busy'; exit 0 ;;
  stop) printf 'stopped' > '{}'; exit 0 ;;
esac
exit 1
"#,
            stop_marker.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&fake_cli, fs::Permissions::from_mode(0o755)).unwrap();

    let mut cmd = tokio::process::Command::new("/bin/sh");
    cmd.env("ALAN_GUEST_WORKDIR", "/tmp")
        .args(["-c", LIBKRUN_GUEST_AGENT_LOOP_SH]);
    let ch = FramedGuestChannel::spawn(cmd).await.unwrap();

    let spec = VmLaunchSpec {
        workstation_name: "busy-stop".to_string(),
        workstation_root: ws_root.clone(),
        vm_id: "alan-ws-busy-stop".to_string(),
        runtime_dir: dir.path().join("rt"),
        disk_image_path: ws_root.join("disk/image/private.img"),
        personal_dir: ws_root.join("disk/data/personal"),
        cache_dir: ws_root.join("disk/data/cache"),
        browser_profile_dir: ws_root.join("disk/data/browser-profile"),
        rootfs_dir: rootfs.clone(),
        projection_ap_socket: None,
        projection_mount_point: None,
        cpus: 2,
        memory_mib: 2048,
        network_enabled: false,
    };
    let substrate = AppleContainerSubstrate::new();
    let session_arc = substrate.insert_session_for_test(fake_cli, spec, ch);
    let handle = VmInstanceHandle {
        vm_id: "alan-ws-busy-stop".to_string(),
        backend: VmBackendKind::AppleContainer,
        pid: None,
        detail: "test".to_string(),
    };

    // Start a real slow `exec` holding the per-VM session mutex, mirroring a hung 600s command.
    let exec_task = tokio::spawn({
        let sub = substrate.clone();
        let h = handle.clone();
        async move { sub.exec(&h, "sleep 30").await }
    });
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        session_arc.try_lock().is_err(),
        "slow exec should hold per-VM session mutex"
    );

    // `stop()` MUST complete promptly (< 6s), capture rootfs, stop container, and unblock `exec`!
    tokio::time::timeout(Duration::from_secs(6), substrate.stop(&handle))
        .await
        .expect("AppleContainerSubstrate::stop must not block behind stuck exec")
        .expect("stop succeeded");
    assert_eq!(
        fs::read(rootfs.join("rootfs-overlay.tar")).unwrap(),
        b"captured-while-busy"
    );
    assert_eq!(fs::read_to_string(&stop_marker).unwrap(), "stopped");
    let exec_res = tokio::time::timeout(Duration::from_secs(3), exec_task)
        .await
        .expect("stuck exec must unblock immediately after stop signals process group")
        .expect("exec task joined");
    assert!(exec_res.is_err());
}
