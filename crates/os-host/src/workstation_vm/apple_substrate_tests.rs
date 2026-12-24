//! Behavior-driven tests for Apple Silicon `apple/container` persistent rootfs planning,
//! controlled-init overlay restoration, and fail-closed capability dropping.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use super::substrate::VmLaunchSpec;
use super::substrate_apple::{
    APPLE_CAPTURE_OVERLAY_SH, APPLE_CONTROLLED_INIT_NO_PROJ_SH, APPLE_CONTROLLED_INIT_WITH_PROJ_SH,
    AppleContainerFingerprint, AppleInstanceMeta, AppleStartPlan, apple_container_start_plan,
    build_apple_capability_free_loop_script, build_apple_create_args,
    invalidate_apple_container_generation,
};
use super::substrate_linux::FramedGuestChannel;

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
    invalidate_apple_container_generation(&ws_root);
    assert_eq!(
        apple_container_start_plan(&ws_root, &rootfs, &fp, true),
        AppleStartPlan::RecreateAndRestoreOverlay {
            capture_existing_before_delete: false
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
    let init_idx = no_proj_args
        .iter()
        .position(|a| a == APPLE_CONTROLLED_INIT_NO_PROJ_SH)
        .expect("controlled init script");
    let inner_loop = &no_proj_args[init_idx + 2];
    let restore_pos = APPLE_CONTROLLED_INIT_NO_PROJ_SH
        .find("tar --numeric-owner -xpf /var/lib/alan-rootfs/rootfs-overlay.tar -C /")
        .expect("tar restore");
    let drop_pos = APPLE_CONTROLLED_INIT_NO_PROJ_SH
        .find("exec setpriv --bounding-set=-all --inh-caps=-all --ambient-caps=-all --no-new-privs")
        .expect("setpriv cap drop");
    assert!(
        restore_pos < drop_pos,
        "rootfs metadata restore must execute before dropping capabilities"
    );
    assert!(inner_loop.contains("^CapEff:[[:space:]]*0*$"));
    assert!(inner_loop.contains("^CapBnd:[[:space:]]*0*$"));
    assert!(inner_loop.contains("^NoNewPrivs:[[:space:]]*1$"));

    // With Host projection: adds `CAP_SYS_ADMIN` and delegates capability drop to `/opt/alan/mount`.
    spec.projection_ap_socket = Some(ap_sock);
    spec.projection_mount_point = Some("/mnt/workstation".to_string());
    let proj_args = build_apple_create_args(&spec, "img@sha256:aaa", Some(&helper_dir)).unwrap();
    assert!(
        proj_args
            .windows(2)
            .any(|w| w[0] == "--cap-add" && w[1] == "CAP_SYS_ADMIN")
    );
    assert!(proj_args.contains(&APPLE_CONTROLLED_INIT_WITH_PROJ_SH.to_string()));
    let proj_restore_pos = APPLE_CONTROLLED_INIT_WITH_PROJ_SH
        .find("tar --numeric-owner -xpf /var/lib/alan-rootfs/rootfs-overlay.tar -C /")
        .expect("tar restore");
    let proj_mount_pos = APPLE_CONTROLLED_INIT_WITH_PROJ_SH
        .find("exec /opt/alan/mount \"$1\"")
        .expect("alan-guest-mount exec");
    assert!(proj_restore_pos < proj_mount_pos);

    // Capture script excludes container runtime bind mounts and `/opt/alan` and preserves numeric IDs.
    for excluded in [
        "--exclude=etc/resolv.conf",
        "--exclude=etc/hosts",
        "--exclude=etc/hostname",
        "--exclude=etc/mtab",
        "--exclude=opt/alan",
        "--numeric-owner",
    ] {
        assert!(
            APPLE_CAPTURE_OVERLAY_SH.contains(excluded),
            "capture script missing `{excluded}`"
        );
    }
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

    // Build a real rootfs overlay tar archive containing `/etc/shadow-fixture`.
    fs::write(src_root.join("etc/shadow-fixture"), "root:preserved\n").unwrap();
    let archive_path = overlay_dir.join("rootfs-overlay.tar");
    let tar_status = std::process::Command::new("tar")
        .args(["-C"])
        .arg(&src_root)
        .args(["-cpf"])
        .arg(&archive_path)
        .arg("etc")
        .status()
        .unwrap();
    assert!(tar_status.success(), "create test overlay tar");
    fs::write(overlay_dir.join(".restore-pending"), b"restore\n").unwrap();

    // Simulate the controlled-init -> cap-drop transition: initially `CapEff` is non-zero
    // (privileged init), `tar -xpf` extracts while caps are active, then mock `setpriv` updates
    // `ALAN_PROC_STATUS_FILE` to all-zero caps + `NoNewPrivs: 1` before execing the inner loop.
    let status_file = dir.path().join("proc-status");
    let init_log = dir.path().join("init-order.log");
    let privileged_status = "CapInh:\t0000000000000000\nCapPrm:\t000000000000010f\nCapEff:\t000000000000010f\nCapBnd:\t000000000000010f\nNoNewPrivs:\t0\n";
    fs::write(&status_file, privileged_status).unwrap();

    let mock_setpriv = mock_bin.join("setpriv");
    fs::write(
        &mock_setpriv,
        r#"#!/bin/sh
set -eu
printf 'setpriv-drop\n' >> "$INIT_LOG"
if [ "${MOCK_DROP_CAPS:-1}" = "1" ]; then
    printf 'CapInh:\t0000000000000000\nCapPrm:\t0000000000000000\nCapEff:\t0000000000000000\nCapBnd:\t0000000000000000\nNoNewPrivs:\t1\n' > "$ALAN_PROC_STATUS_FILE"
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
    let test_init = format!(
        r#"set -eu
if [ -f '{overlay}/.restore-pending' ]; then
    grep -q '^CapEff:[[:space:]]*000000000000010f$' "$ALAN_PROC_STATUS_FILE"
    printf 'tar-restore-with-init-caps\n' >> "$INIT_LOG"
    tar -xpf '{overlay}/rootfs-overlay.tar' -C '{dst}'
fi
exec '{setpriv}' --bounding-set=-all --inh-caps=-all --ambient-caps=-all --no-new-privs -- /bin/sh -c "$1"
"#,
        overlay = overlay_dir.display(),
        dst = dst_root.display(),
        setpriv = mock_setpriv.display()
    );

    let mut cmd = tokio::process::Command::new("/bin/sh");
    cmd.env("ALAN_GUEST_WORKDIR", &personal)
        .env("ALAN_PROC_STATUS_FILE", &status_file)
        .env("INIT_LOG", &init_log)
        .env("MOCK_DROP_CAPS", "1")
        .args(["-c", &test_init, "alan-init", &inner_loop]);
    let mut channel = FramedGuestChannel::spawn(cmd).await.unwrap();

    // Verify restore ran BEFORE capability drop, restored the archived file, and workloads execute
    // cleanly through the capability-free framed channel.
    assert_eq!(
        fs::read_to_string(&init_log).unwrap(),
        "tar-restore-with-init-caps\nsetpriv-drop\n"
    );
    assert_eq!(
        fs::read_to_string(dst_root.join("etc/shadow-fixture")).unwrap(),
        "root:preserved\n"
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
    channel.kill_and_wait(false).await;

    // Fail-closed check: if capabilities are NOT dropped, boot MUST abort before readiness!
    fs::write(&status_file, privileged_status).unwrap();
    let mut fail_cmd = tokio::process::Command::new("/bin/sh");
    fail_cmd
        .env("ALAN_GUEST_WORKDIR", &personal)
        .env("ALAN_PROC_STATUS_FILE", &status_file)
        .env("INIT_LOG", &init_log)
        .env("MOCK_DROP_CAPS", "0")
        .args(["-c", &test_init, "alan-init", &inner_loop]);
    let err = match FramedGuestChannel::spawn(fail_cmd).await {
        Ok(mut ch) => {
            ch.kill_and_wait(false).await;
            panic!("boot must fail closed when capabilities remain set");
        }
        Err(err) => err,
    };
    assert!(
        err.to_string()
            .contains("workstation capability drop failed"),
        "expected fail-closed capability drop error, got {err:?}"
    );
}
