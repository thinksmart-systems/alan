//! A single libkrun process per command. The guest root contains only trusted
//! boot files, the staged project and the private dependency snapshot.
use super::guest::{HELPER, capture, guest_scope, serve_guest};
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
        let (guest, services) = guest_scope(&service, owner)?;
        ensure!(
            !BUSYBOX.is_empty() && !HELPER.is_empty(),
            "microVM requires a Host built with static Linux BusyBox and alan-guest-mount"
        );
        OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .context("microVM requires accessible KVM")?;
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
            fs::write(root.join("boot.sh"), include_str!("krun-boot.sh"))?;
            fs::write(root.join("start"), START)?;
            fs::write(root.join("task"), command)?;
            Ok((input, root, source))
        })
        .await??;
        let (mut tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let result = async {
                let authorized = || {
                    service.process_holds_grant(owner, &grant)
                        && service.active_grant_export(&source).is_some()
                        && (guest.is_none() || service.guest_services_live(owner))
                };
                ensure!(!tx.is_closed() && authorized(), "guest authority revoked");
                // No shell, no fork after unshare, no user data on the kernel
                // command line. Kill and reap the VMM before removing its root.
                let mut launch = Command::new("/usr/bin/unshare");
                launch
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
                    .arg(&root);
                let bridge;
                let listener = if guest.is_some() {
                    bridge = tempfile::tempdir_in("/tmp")?;
                    fs::set_permissions(bridge.path(), fs::Permissions::from_mode(0o700))?;
                    let socket = bridge.path().join("ap");
                    launch.arg(&socket);
                    Some(tokio::net::UnixListener::bind(socket)?)
                } else {
                    None
                };
                let mut child = launch
                    .current_dir("/")
                    .env_clear()
                    .kill_on_drop(true)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .context("cannot launch rootless libkrun")?;
                let vmm = child.id().context("missing VMM process")?;
                let broker = async {
                    if let (Some(listener), Some(tree)) = (listener, &guest) {
                        let (peer, _) = listener.accept().await?;
                        ensure!(
                            peer.peer_cred()?.pid() == Some(vmm as i32),
                            "unexpected socket peer"
                        );
                        drop(listener);
                        let (read, write) = peer.into_split();
                        serve_guest(tokio::io::BufReader::new(read), write, tree, authorized)
                            .await?;
                    }
                    std::future::pending::<Result<ExecResult>>().await
                };
                let result = tokio::select! {
                    biased;
                    () = tx.closed() => Err(anyhow::anyhow!("guest cancelled")),
                    () = tokio::time::sleep(timeout) => Err(anyhow::anyhow!("guest timed out")),
                    result = capture(&mut child, "linux-kvm", services) => result,
                    error = broker => error,
                };
                if child.try_wait()?.is_none() {
                    child.kill().await?;
                }
                result
            }
            .await;
            if let Some(tree) = guest {
                tree.clunk_all().await;
            }
            drop(input);
            let _ = tx.send(result);
        });
        rx.await?
    }
}
