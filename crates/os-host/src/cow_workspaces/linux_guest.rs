//! A single libkrun process per command. The guest root contains only trusted
//! boot files, the staged project and the private dependency snapshot.
use super::guest::{HELPER, capture};
use super::*;
use alan_agent_engine::tools::ExecResult;
use anyhow::ensure;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

#[cfg(embedded_busybox)]
pub(super) const BUSYBOX: &[u8] = include_bytes!(env!("ALAN_GUEST_BUSYBOX"));
#[cfg(not(embedded_busybox))]
pub(super) const BUSYBOX: &[u8] = &[];

const BOOT: &str = r#"set -e
/bin/busybox --install -s /bin
mount -o bind /deps /deps
mount -o remount,bind,ro /deps
exec /mount --offline
"#;

const START: &str = concat!(
    "grep -q '^NoNewPrivs:[[:space:]]*1$' /proc/self/status || exit 1\n",
    include_str!("guest-start.sh"),
    "exec /bin/sh /task\n"
);

impl CowWorkspaceIsolationAdapter {
    pub(super) async fn run_microvm(
        &self,
        owner: Pid,
        service: Arc<HostMountService>,
        grant: String,
        command: String,
        files: Vec<(PathBuf, Vec<u8>)>,
        timeout: Duration,
    ) -> Result<ExecResult> {
        ensure!(
            service.guest_namespace(owner)?.is_none(),
            "scoped Linux guest unavailable"
        );
        ensure!(
            !BUSYBOX.is_empty() && !HELPER.is_empty(),
            "microVM requires a Host built with static Linux BusyBox and alan-guest-mount"
        );
        ensure!(
            OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/kvm")
                .is_ok(),
            "microVM requires accessible KVM"
        );
        ensure!(
            fs::metadata("/proc/self")?.uid() != 0,
            "microVM requires an unprivileged Host user"
        );
        let adapter = self.clone();
        let mounts = service.clone();
        let source = grant.clone();
        let (input, root, source) = tokio::task::spawn_blocking(move || -> Result<_> {
            let (input, source) = adapter.stage_guest(owner, &mounts, source, files)?;
            let dir = &input.record.workspace_dir;
            let root = dir.join("rootfs");
            fs::create_dir(&root)?;
            for sub in ["bin", "dev", "proc", "sys", "tmp", "run", "etc"] {
                fs::create_dir(root.join(sub))?;
            }
            fs::rename(&input.record.tree_path, root.join("workspace"))?;
            fs::rename(dir.join("deps"), root.join("deps"))?;
            for (name, bytes) in [("bin/busybox", BUSYBOX), ("mount", HELPER)] {
                let target = root.join(name);
                fs::write(&target, bytes)?;
                fs::set_permissions(target, fs::Permissions::from_mode(0o555))?;
            }
            fs::write(root.join("boot.sh"), BOOT)?;
            fs::write(root.join("start"), START)?;
            fs::write(root.join("task"), command)?;
            Ok((input, root, source))
        })
        .await??;
        let (mut tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let result = async {
                ensure!(
                    !tx.is_closed()
                        && service.process_holds_grant(owner, &grant)
                        && service.active_grant_export(&source).is_some(),
                    "guest authority revoked"
                );
                // No shell, no fork after unshare, no user data on the kernel
                // command line. Kill and reap the VMM before removing its root.
                let mut child = Command::new("/usr/bin/unshare")
                    .args([
                        "--user",
                        "--map-root-user",
                        "--net",
                        "--mount",
                        "/usr/bin/python3",
                        "-IS",
                        "-c",
                        include_str!("krun.py"),
                    ])
                    .arg(&root)
                    .current_dir("/")
                    .env_clear()
                    .kill_on_drop(true)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .context("cannot launch rootless libkrun")?;
                let result = tokio::select! {
                    biased;
                    () = tx.closed() => Err(anyhow::anyhow!("guest cancelled")),
                    () = tokio::time::sleep(timeout) => Err(anyhow::anyhow!("guest timed out")),
                    result = capture(&mut child, "linux-kvm", vec![]) => result,
                };
                if child.try_wait()?.is_none() {
                    child.kill().await?;
                }
                result
            }
            .await;
            drop(input);
            let _ = tx.send(result);
        });
        rx.await?
    }
}
