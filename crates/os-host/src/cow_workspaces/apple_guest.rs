//! Offline Rust checks in a disposable Apple VM. Host-owned preparation and
//! cleanup outlive the caller if its Tool Process gets cancelled.
use super::*;
use alan_agent_engine::tools::ExecResult;
use alan_ap::{
    ErrorCode, InProcessTransport, read_tagged_request_frame, write_tagged_response_frame,
};
use alan_kernel::MountFs;
use anyhow::ensure;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UnixStream;

#[cfg(embedded_guest_mount)]
const HELPER: &[u8] = include_bytes!(env!("ALAN_GUEST_MOUNT"));
#[cfg(not(embedded_guest_mount))]
const HELPER: &[u8] = &[];
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const IMAGE: &str = "docker.io/library/rust@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900";

const APPLE_CLI: &str = r#"-R=anchor apple generic and identifier "com.apple.container.cli" and certificate leaf[subject.OU] = "UPBK2H6LZM""#;

// The native operator provisions a flat set of reviewed distribution archives.
// Never use a developer's live Cargo, npm or pip directories as a guest mount.
pub(super) fn dependency_dir(store: &crate::SystemStorePaths, project: &Path) -> Result<PathBuf> {
    let meta = project.symlink_metadata()?;
    ensure!(meta.is_dir(), "missing project");
    let key = format!(
        "{}-{}-{}",
        meta.dev(),
        meta.ino(),
        hash::to_hex(&hash::Sha256::digest_bytes(
            project.as_os_str().as_encoded_bytes()
        ))
    );
    let digest = IMAGE.split_once("sha256:").context("unpinned guest")?.1;
    Ok(store
        .service("guest-deps")?
        .join("microvm")
        .join(digest)
        .join(key))
}

pub(super) fn stage_dependencies(
    store: &crate::SystemStorePaths,
    project: &Path,
    output: &Path,
) -> Result<()> {
    let root = dependency_dir(store, project)?;
    if !root.try_exists()? {
        return Ok(());
    }
    ensure!(
        root.canonicalize()?
            == store
                .root
                .canonicalize()?
                .join(root.strip_prefix(&store.root)?),
        "linked dependency directory"
    );
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        ensure!(
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !n.starts_with('.'))
                && matches!(
                    path.extension().and_then(|e| e.to_str()),
                    Some("crate" | "tgz" | "whl")
                )
                && entry.file_type()?.is_file(),
            "expected only reviewed dependency archives"
        );
        let mut source = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let meta = source.metadata()?;
        ensure!(meta.is_file() && meta.nlink() == 1, "linked dependency");
        let mut copy = fs::File::create_new(output.join(entry.file_name()))?;
        std::io::copy(&mut source, &mut copy)?;
    }
    Ok(())
}

impl CowWorkspaceIsolationAdapter {
    pub(super) async fn run_apple(
        &self,
        owner: Pid,
        service: Arc<HostMountService>,
        grant: String,
        command: String,
        files: Vec<(PathBuf, Vec<u8>)>,
        timeout: Duration,
    ) -> anyhow::Result<ExecResult> {
        let guest = service.guest_namespace(owner)?;
        let services = guest
            .iter()
            .flat_map(|ns| ns.describe())
            .map(|(path, _)| path)
            .collect();
        let guest = guest.map(|ns| Arc::new(MountFs::new(ns)));
        ensure!(
            guest.is_none() || !HELPER.is_empty(),
            "scoped microVM requires a Host built with ALAN_GUEST_MOUNT"
        );
        let manager = self.manager.clone();
        let source_grants = self.source_grants.clone();
        let mounts = service.clone();
        let source = grant.clone();
        let (input, cli, source_grant) = tokio::task::spawn_blocking(move || {
            let cli = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .filter(|path| path.is_absolute())
                .map(|path| path.join("container"))
                .find(|path| path.is_file())
                .context("microVM requires Apple container")?;
            let cli = fs::canonicalize(cli)?;
            let verified = std::process::Command::new("/usr/bin/codesign")
                .env_clear()
                .current_dir("/")
                .args(["--verify", APPLE_CLI])
                .arg(&cli)
                .output()?;
            ensure!(
                verified.status.success(),
                "Apple container signature verification failed"
            );

            let (instance, store, workspace) = {
                let state = manager.state.lock().unwrap_or_else(|e| e.into_inner());
                let projected = state
                    .workspaces
                    .values()
                    .find(|r| r.projected_grant_ids.contains(&source));
                (
                    state.instance_dir.clone(),
                    state.config.system_store.clone(),
                    projected.map(|r| r.workspace_ref.clone()),
                )
            };
            // CoW children share the original project's vetted packages, never a
            // project selected by the command, its cwd string or a reusable grant ID.
            let source = match workspace {
                Some(id) => source_grants
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(id.as_str())
                    .cloned()
                    .unwrap_or(source),
                None => source,
            };
            let project =
                adapters::resolve_grant_host_root(&mounts, &source).map_err(anyhow::Error::msg)?;
            let stage = tempfile::tempdir_in(instance)?;
            for (path, bytes) in files {
                ensure!(
                    !path.as_os_str().is_empty()
                        && path
                            .components()
                            .all(|c| matches!(c, std::path::Component::Normal(_))),
                    "invalid guest input path"
                );
                let target = stage.path().join(path);
                fs::create_dir_all(target.parent().context("missing parent")?)?;
                fs::File::create_new(target)?.write_all(&bytes)?;
            }
            let input = manager.pin_input(
                stage.path().to_path_buf(),
                "check".into(),
                owner,
                CloneFallbackPolicy::RequireNativeCow,
            )?;
            let deps = input.record.workspace_dir.join("deps");
            fs::create_dir(&deps)?;
            stage_dependencies(&store, &project, &deps)?;
            Ok::<_, anyhow::Error>((input, cli, source))
        })
        .await??;
        // Create a stopped VM before attaching. Cancelling a single "run" client
        // during startup can otherwise leave an executing VM behind.
        let (mut tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let result = async {
                let apple = || {
                    let mut cmd = Command::new(&cli);
                    cmd.env_clear()
                        .current_dir("/")
                        .kill_on_drop(true)
                        .stdin(Stdio::null());
                    cmd
                };
                let tree = input
                    .record
                    .tree_path
                    .to_str()
                    .context("invalid guest workspace")?;
                ensure!(!tree.contains([':', ',']), "unsupported volume path");
                let deps = input.record.workspace_dir.join("deps");
                let name = format!("alan-check-{}", uuid::Uuid::new_v4());
                let cached = apple().args(["image", "inspect", IMAGE]).output().await?;
                ensure!(
                    cached.status.success(),
                    "microVM requires Apple container with cached image {IMAGE}"
                );
                ensure!(!tx.is_closed(), "guest cancelled");
                let mut create = apple();
                create
                    .args(["create", "--name", &name, "--network", "none", "--no-dns"])
                    .args(["--cpus", "1", "--memory", "768M", "--volume"])
                    .arg(format!("{tree}:/workspace"))
                    .arg("--mount")
                    .arg(format!(
                        "type=bind,source={},target=/deps,readonly",
                        deps.display()
                    ))
                    .args(["--workdir", "/workspace"]);
                // Publish only the guest listener. The private Host directory
                // survives until deletion, and contains no login attachment.
                let bridge;
                let socket = if guest.is_some() {
                    bridge = tempfile::tempdir_in("/private/tmp")?;
                    fs::set_permissions(bridge.path(), fs::Permissions::from_mode(0o700))?;
                    let bin = bridge.path().join("bin");
                    fs::create_dir(&bin)?;
                    let helper = bin.join("mount");
                    fs::write(&helper, HELPER)?;
                    fs::set_permissions(&helper, fs::Permissions::from_mode(0o555))?;
                    let socket = bridge.path().join("ap");
                    create
                        .args(["--cap-add", "CAP_SYS_ADMIN", "--mount"])
                        .arg(format!(
                            "type=bind,source={},target=/opt/alan,readonly",
                            bin.display()
                        ))
                        .arg("--publish-socket")
                        .arg(format!("{}:/run/alan/ap.sock", socket.display()))
                        .args(["--entrypoint", "/opt/alan/mount", IMAGE]);
                    Some(socket)
                } else {
                    create.args(["--cap-drop", "ALL", "--entrypoint", "/bin/sh", IMAGE, "-c"]);
                    None
                };
                let authorized = || {
                    service.process_holds_grant(owner, &grant)
                        && (source_grant == grant
                            || service.active_grant_export(&source_grant).is_some())
                        && (guest.is_none() || service.guest_services_live(owner))
                };
                ensure!(authorized(), "guest authority revoked");
                let created = create
                    .args([
                        r#"set -e
                           test "$(uname -s)" = Linux
                           test "$(ls /sys/class/net)" = lo
                           grep -q '^CapEff:[[:space:]]*0*$' /proc/self/status
                           if touch /deps/.probe 2>/dev/null; then exit 1; fi
                           export CARGO_HOME=/workspace/.cache/cargo
                           export npm_config_store_dir=/workspace/.cache/pnpm
                           export PIP_CACHE_DIR=/workspace/.cache/pip
                           export PIP_NO_INDEX=1 PIP_FIND_LINKS=/deps CARGO_NET_OFFLINE=true
                           mkdir -p "$CARGO_HOME" "$npm_config_store_dir" "$PIP_CACHE_DIR"
                           printf 'alan-ready\n'
                           exec /bin/sh -c "$1""#,
                        "alan",
                        &command,
                    ])
                    .output()
                    .await?;
                ensure!(created.status.success(), "Apple VM creation failed");
                let broker = async {
                    if let (Some(socket), Some(root)) = (&socket, &guest) {
                        // The Apple proxy may accept before the Linux listener
                        // is ready. Admit just the first peer to send a frame.
                        loop {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            let Ok(stream) = UnixStream::connect(socket).await else {
                                continue;
                            };
                            let (read, mut write) = stream.into_split();
                            let mut read = BufReader::new(read);
                            if !matches!(read.fill_buf().await,Ok(b) if !b.is_empty()) {
                                continue;
                            }
                            let tree = InProcessTransport::new(root.clone());
                            while let Some((tag, request)) =
                                read_tagged_request_frame(&mut read).await?
                            {
                                let response = if authorized() {
                                    let result = tree.call(request).await;
                                    if authorized() {
                                        result
                                    } else {
                                        Err(ErrorCode::NoAccess)
                                    }
                                } else {
                                    Err(ErrorCode::NoAccess)
                                };
                                write_tagged_response_frame(&mut write, tag, &response).await?;
                            }
                            break;
                        }
                    }
                    std::future::pending::<Result<ExecResult>>().await
                };
                let run = async {
                    ensure!(authorized(), "guest authority revoked");
                    let mut child = apple()
                        .args(["start", "--attach", &name])
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .spawn()?;
                    // Return from the reader on overflow. Waiting for exit with a
                    // full pipe would leave a verbose child blocked until timeout.
                    async fn read_output(
                        stream: impl tokio::io::AsyncRead + Unpin,
                    ) -> std::io::Result<Vec<u8>> {
                        const MAX: u64 = 1 << 20;
                        let mut data = Vec::new();
                        if stream.take(MAX + 1).read_to_end(&mut data).await? > MAX as usize {
                            return Err(std::io::Error::other("guest output exceeded 1 MiB"));
                        }
                        Ok(data)
                    }
                    let out = child.stdout.take().context("no stdout")?;
                    let err = child.stderr.take().context("no stderr")?;
                    let (status, stdout, stderr) =
                        tokio::try_join!(child.wait(), read_output(out), read_output(err))?;
                    let stdout = stdout
                        .strip_prefix(b"alan-ready\n")
                        .context("offline Apple VM not established")?;
                    Ok::<_, anyhow::Error>(ExecResult {
                        isolation: alan_agent_protocol::CommandIsolation {
                            required: Some(alan_agent_protocol::ExecutionIsolation::Microvm),
                            actual: "apple-microvm".into(),
                            workspace: "disposable CoW".into(),
                            services,
                        },
                        stdout: String::from_utf8_lossy(stdout).into_owned(),
                        stderr: String::from_utf8_lossy(&stderr).into_owned(),
                        exit_code: status.code().unwrap_or(-1),
                    })
                };
                let result = tokio::select! {
                    biased;
                    () = tx.closed() => Err(anyhow::anyhow!("guest cancelled")),
                    () = tokio::time::sleep(timeout) => Err(anyhow::anyhow!("guest timed out")),
                    result = run => result,
                    error = broker => error,
                };
                if let Some(root) = &guest {
                    root.clunk_all().await;
                }
                let deleted = apple().args(["delete", "--force", &name]).output().await?;
                if !deleted.status.success() {
                    tracing::error!(%name, "Apple VM cleanup failed");
                    anyhow::bail!("could not delete {name}, reconcile with Apple container");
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
