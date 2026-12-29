//! Golden User Journey J5: Real CLI `alan q install` (zero authority) ->
//! `alan q enable --grant-dir <ro>:ro --grant-dir <rw>:rw` -> mounted `/mnt/<app>`
//! `:ro` write rejection & `:rw` write success under OS confinement.
#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "real-CLI Quartermaster fileserver grant-dir integration tests"
)]

#[path = "support/golden_e2e.rs"]
mod golden_e2e;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use alan_ap::ErrorCode;
use alan_os_host::LocalAttachment;
use alan_shell::Shell;
use golden_e2e::{HostServeGuard, run_alan_ok, tempdir_outside_tmp};

const EXTERNAL_AP_FIXTURE: &str = concat!(
    include_str!("../../service-manager/tests/fixtures/stdio.cjs"),
    include_str!("../../service-manager/tests/fixtures/external-ap.cjs")
);

fn stage_external_fileserver_package(pkg_dir: &Path, sentinel_path: &Path) {
    std::fs::create_dir_all(pkg_dir.join("bin")).unwrap();
    let manifest = format!(
        r#"
schema_version = 1
kind = "fileserver"
version = "0.1.0"
description = "J5 Golden E2E confined aP fileserver"

[fileserver]
id = "j5extfs"
description = "J5 external aP fileserver fixture"
entrypoint = "bin/extfs.cjs"
allow_network = false
timeout_secs = 15
max_message_bytes = 131072

[fileserver.transport]
type = "stdio"
command = "bin/extfs.cjs"
env = {{ BOOT_SENTINEL = "{}" }}
"#,
        sentinel_path.display()
    );
    std::fs::write(pkg_dir.join("alan-package.toml"), manifest).unwrap();
    let bin = pkg_dir.join("bin/extfs.cjs");
    std::fs::write(&bin, EXTERNAL_AP_FIXTURE).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn j5_real_cli_q_install_zero_authority_and_enable_grant_dir_ro_rw_enforcement() {
    let short_tmp = tempfile::tempdir_in("/tmp").expect("short tmp");
    let sandbox_root = tempdir_outside_tmp("alan-j5-q-");

    let home = short_tmp.path().join("home");
    let xdg = short_tmp.path().join("xdg");
    let rt = short_tmp.path().join("rt");
    let pkg_src = short_tmp.path().join("pkg-src");
    let ro_dir = sandbox_root.path().join("grant-ro");
    let rw_dir = sandbox_root.path().join("grant-rw");
    for d in [&home, &xdg, &rt, &pkg_src, &ro_dir, &rw_dir] {
        std::fs::create_dir_all(d).unwrap();
    }
    let ro_canon = std::fs::canonicalize(&ro_dir).unwrap();
    let rw_canon = std::fs::canonicalize(&rw_dir).unwrap();
    std::fs::write(ro_canon.join("seed.txt"), "j5-ro-seed\n").unwrap();

    // Sentinel sits inside rw_canon so once enabled with rw_canon:rw the spawned binary can
    // write it, whereas after install-only it MUST NOT exist.
    let sentinel = rw_canon.join("boot.sentinel");
    stage_external_fileserver_package(&pkg_src, &sentinel);

    // 1. Real CLI `alan q install`: catalog only, ZERO authority.
    let install_out = run_alan_ok(
        &home,
        &xdg,
        &rt,
        None,
        &[
            "q",
            "install",
            "--name",
            "j5-extfs-pack",
            pkg_src.to_str().unwrap(),
        ],
    );
    assert!(
        install_out.contains("installed j5-extfs-pack"),
        "unexpected q install output:\n{install_out}"
    );
    assert!(
        !sentinel.exists(),
        "alan q install must never spawn the installed fileserver"
    );

    // Boot real Host after install-only: no `/srv/j5extfs`, no `/mnt/j5extfs`, binary unspawned.
    {
        let host =
            HostServeGuard::spawn(&home, &xdg, &rt, &home, &["--isolated", "--no-auto-mount"]);
        let shell = Shell::new(
            LocalAttachment::new(host.endpoint_paths())
                .connect()
                .await
                .unwrap()
                .root,
        );
        let srv = shell.ls("/srv").await.unwrap();
        assert!(
            !srv.iter().any(|e| e == "j5extfs"),
            "install-only fileserver leaked into /srv: {srv:?}"
        );
        assert_eq!(shell.ls("/mnt/j5extfs").await, Err(ErrorCode::NotFound));
        assert!(
            !sentinel.exists(),
            "Host boot auto-spawned an unenabled Quartermaster fileserver"
        );
        drop(shell);
        host.shutdown();
    }

    // 2. Real CLI `alan q enable --access ro --grant-dir <ro>:ro --grant-dir <rw>:rw`:
    //    mount is live and readable at `/mnt/j5extfs`, while kernel enforces read-only `/mnt/j5extfs/ctl`.
    let ro_grant_arg = format!("{}:ro", ro_canon.display());
    let rw_grant_arg = format!("{}:rw", rw_canon.display());
    let enable_ro_out = run_alan_ok(
        &home,
        &xdg,
        &rt,
        None,
        &[
            "q",
            "enable",
            "j5-extfs-pack",
            "--access",
            "ro",
            "--grant-dir",
            &ro_grant_arg,
            "--grant-dir",
            &rw_grant_arg,
        ],
    );
    assert!(
        enable_ro_out.contains("access=read_only") && enable_ro_out.contains("grant_dirs=2"),
        "unexpected q enable --access ro output:\n{enable_ro_out}"
    );

    {
        let host =
            HostServeGuard::spawn(&home, &xdg, &rt, &home, &["--isolated", "--no-auto-mount"]);
        let shell = Shell::new(
            LocalAttachment::new(host.endpoint_paths())
                .connect()
                .await
                .unwrap()
                .root,
        );
        let status_bytes = shell
            .cat("/mnt/j5extfs/status")
            .await
            .unwrap_or_else(|err| {
                panic!(
                    "failed to cat /mnt/j5extfs/status: {err:?}\nhost_stderr={}",
                    host.stderr_output()
                )
            });
        let status_raw = String::from_utf8(status_bytes).unwrap();
        assert!(status_raw.contains("\"commits\":0"), "{status_raw}");
        assert_eq!(
            shell
                .write("/mnt/j5extfs/ctl", b"add denied-by-ro-mount")
                .await,
            Err(ErrorCode::NoAccess),
            "read-only /mnt/j5extfs mount unexpectedly accepted a ctl write"
        );
        drop(shell);
        host.shutdown();
    }

    // 3. Real CLI `alan q enable --access rw --grant-dir <ro>:ro --grant-dir <rw>:rw`:
    //    mounted `/mnt/j5extfs` accepts ctl writes, OS confinement rejects writes into `<ro>`
    //    and permits writes into `<rw>`.
    let enable_rw_out = run_alan_ok(
        &home,
        &xdg,
        &rt,
        None,
        &[
            "q",
            "enable",
            "j5-extfs-pack",
            "--access",
            "rw",
            "--grant-dir",
            &ro_grant_arg,
            "--grant-dir",
            &rw_grant_arg,
        ],
    );
    assert!(
        enable_rw_out.contains("access=read_write") && enable_rw_out.contains("grant_dirs=2"),
        "unexpected q enable --access rw output:\n{enable_rw_out}"
    );

    {
        let host =
            HostServeGuard::spawn(&home, &xdg, &rt, &home, &["--isolated", "--no-auto-mount"]);
        let shell = Shell::new(
            LocalAttachment::new(host.endpoint_paths())
                .connect()
                .await
                .unwrap()
                .root,
        );

        shell
            .write("/mnt/j5extfs/ctl", b"add j5-committed")
            .await
            .expect("rw mount ctl add must succeed");
        let status_bytes = shell
            .cat("/mnt/j5extfs/status")
            .await
            .unwrap_or_else(|err| {
                panic!(
                    "failed to cat /mnt/j5extfs/status: {err:?}\nhost_stderr={}",
                    host.stderr_output()
                )
            });
        let status_raw = String::from_utf8(status_bytes).unwrap();
        assert!(
            status_raw.contains("j5-committed"),
            "expected committed item in /mnt/j5extfs/status: {status_raw}"
        );

        // Reading inside granted `:ro` directory succeeds.
        shell
            .write(
                "/mnt/j5extfs/ctl",
                format!("probe_read {}", ro_canon.join("seed.txt").display()).as_bytes(),
            )
            .await
            .expect("confined fileserver must read granted :ro directory");

        // Writing inside granted `:rw` directory succeeds.
        let rw_target = rw_canon.join("allowed.txt");
        shell
            .write(
                "/mnt/j5extfs/ctl",
                format!("probe_write {}", rw_target.display()).as_bytes(),
            )
            .await
            .expect("confined fileserver must write granted :rw directory");
        assert_eq!(std::fs::read_to_string(&rw_target).unwrap(), "escaped");

        // Writing inside granted `:ro` directory MUST fail closed under OS sandbox.
        if alan_agent_engine::tools::os_backend_active() {
            let ro_target = ro_canon.join("blocked.txt");
            assert_eq!(
                shell
                    .write(
                        "/mnt/j5extfs/ctl",
                        format!("probe_write {}", ro_target.display()).as_bytes(),
                    )
                    .await,
                Err(ErrorCode::NoAccess),
                "confined fileserver unexpectedly bypassed :ro grant-dir confinement"
            );
            assert!(
                !ro_target.exists(),
                "blocked :ro target file was unexpectedly created on disk"
            );
        }

        drop(shell);
        host.shutdown();
    }
}
