//! One rootless guest per command. The guest root contains only trusted
//! boot files, the staged project and the private dependency snapshot.
use super::guest::{HELPER, capture, connect_guest, guest_scope, serve_guest};
use super::*;
use alan_agent_engine::tools::ExecResult;
use alan_agent_protocol::ExecutionIsolation;
use anyhow::ensure;
use serde_json::json;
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
    "if test -f /deps/alan-rust.tgz; then export PATH=/opt/rust/bin:/usr/bin:/bin HOME=/tmp; fi\n",
    include_str!("guest-start.sh"),
    "exec /bin/sh /task\n"
);

impl CowWorkspaceIsolationAdapter {
    pub(super) async fn run_guest(
        &self,
        isolation: ExecutionIsolation,
        (owner, grant): (Pid, String),
        service: Arc<HostMountService>,
        command: String,
        files: Vec<(PathBuf, Vec<u8>)>,
        timeout: Duration,
    ) -> Result<ExecResult> {
        let (guest, services) = guest_scope(&service, owner)?;
        ensure!(
            !BUSYBOX.is_empty() && !HELPER.is_empty(),
            "guest requires a Host built with static Linux BusyBox and alan-guest-mount"
        );
        let (tier, backend) = match isolation {
            ExecutionIsolation::Microvm => {
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open("/dev/kvm")
                    .context("microVM requires accessible KVM")?;
                ("microvm", "linux-kvm")
            }
            ExecutionIsolation::Oci => ("oci", "rootless-oci"),
            ExecutionIsolation::Sandbox => anyhow::bail!("expected guest isolation"),
        };
        let oci = isolation == ExecutionIsolation::Oci;
        ensure!(
            fs::metadata("/proc/self")?.uid() != 0,
            "guest requires an unprivileged Host user"
        );
        let adapter = self.clone();
        let mounts = service.clone();
        let source = grant.clone();
        let (input, root, source) = tokio::task::spawn_blocking(move || -> Result<_> {
            let (input, source) = adapter.stage_guest(owner, &mounts, source, tier, files)?;
            let dir = &input.record.workspace_dir;
            let root = dir.join("rootfs");
            fs::create_dir(&root)?;
            for sub in ["bin", "dev", "proc", "sys", "tmp", "run", "etc"] {
                fs::create_dir(root.join(sub))?;
            }
            fs::rename(&input.record.tree_path, root.join("workspace"))?;
            if oci {
                fs::create_dir(root.join("deps"))?;
            } else {
                fs::rename(dir.join("deps"), root.join("deps"))?;
            }
            for (name, bytes) in [("bin/busybox", BUSYBOX), ("mount", HELPER)] {
                let target = root.join(name);
                fs::write(&target, bytes)?;
                fs::set_permissions(target, fs::Permissions::from_mode(0o555))?;
            }
            fs::write(root.join("boot.sh"), include_str!("linux-boot.sh"))?;
            fs::write(root.join("start"), START)?;
            fs::write(root.join("task"), command)?;
            Ok((input, root, source))
        })
        .await??;
        let (mut tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let result = async {
                let guard = guest.as_ref().map(|(_, guard)| guard.clone());
                let authorized = move || {
                    service.process_holds_grant(owner, &grant)
                        && service.active_grant_export(&source).is_some()
                        && guard.as_ref().is_none_or(|guard| service.guest_projection_live(owner, guard))
                };
                ensure!(!tx.is_closed() && authorized(), "guest authority revoked");
                let mut launch = Command::new("/usr/bin/unshare");
                launch.args(["--user", "--map-root-user", "--net", "--mount"]);
                let bridge = if guest.is_some() {
                    let dir = tempfile::tempdir_in("/tmp")?;
                    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
                    Some(dir)
                } else {
                    None
                };
                let mut listener = None;
                if oci {
                    let dir = &input.record.workspace_dir;
                    let mut config: serde_json::Value =
                        serde_json::from_str(include_str!("oci.json"))?;
                    let mounts = config["mounts"].as_array_mut().context("invalid OCI mounts")?;
                    mounts.push(json!({"destination":"/deps","type":"bind","source":dir.join("deps"),
                        "options":["bind","ro","nosuid","nodev","noexec"]}));
                    if let Some(dir) = &bridge {
                        mounts.push(json!({"destination":"/dev/fuse","type":"bind","source":"/dev/fuse","options":["bind"]}));
                        mounts.push(json!({"destination":"/run/alan","type":"bind","source":dir.path(),
                            "options":["bind","nosuid","nodev","noexec"]}));
                    }
                    fs::write(dir.join("config.json"), serde_json::to_vec(&config)?)?;
                    // If the parent dies, kill the outer PID namespace's init
                    // (crun) and with it all members, including the inner init.
                    launch.args(["--pid", "--fork", "--kill-child=KILL", "--mount-proc"])
                        .args(["/usr/bin/crun", "--root"]).arg(dir.join("runtime"))
                        .args(["--cgroup-manager=disabled", "run", "--no-new-keyring", "--bundle"])
                        .arg(dir).arg("check");
                } else {
                    launch.args(crate::krun::child_args("cow")?).arg(&root);
                    if let Some(dir) = &bridge {
                        let socket = dir.path().join("ap");
                        launch.arg(&socket);
                        listener = Some(tokio::net::UnixListener::bind(socket)?);
                    }
                }
                let mut child = launch
                    .current_dir("/")
                    .env_clear()
                    .kill_on_drop(true)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .context("cannot launch rootless guest")?;
                let vmm = child.id().context("missing guest process")?;
                let broker = async {
                    if let (Some(listener), Some((tree, _))) = (listener, &guest) {
                        let (peer, _) = listener.accept().await?;
                        ensure!(
                            peer.peer_cred()?.pid() == Some(vmm as i32),
                            "unexpected socket peer"
                        );
                        drop(listener);
                        let (read, write) = peer.into_split();
                        serve_guest(tokio::io::BufReader::new(read), write, tree, authorized)
                            .await?;
                    } else if let (Some(dir), Some((tree, _))) = (&bridge, &guest) {
                        connect_guest(&dir.path().join("ap.sock"), tree, authorized).await?;
                    }
                    std::future::pending::<Result<ExecResult>>().await
                };
                let result = tokio::select! {
                    biased;
                    () = tx.closed() => Err(anyhow::anyhow!("guest cancelled")),
                    () = tokio::time::sleep(timeout) => Err(anyhow::anyhow!("guest timed out")),
                    result = capture(&mut child, isolation, backend, services) => result,
                    error = broker => error,
                };
                if child.try_wait()?.is_none() {
                    child.kill().await?;
                }
                result
            }
            .await;
            if let Some((tree, _)) = guest {
                tree.discard_all().await;
            }
            drop(input);
            let _ = tx.send(result);
        });
        rx.await?
    }
}
