//! Offline checks in a disposable guest. Host-owned preparation and
//! cleanup outlive the caller if its Tool Process gets cancelled.
use super::*;
use alan_agent_engine::tools::ExecResult;
use alan_agent_protocol::ExecutionIsolation;
use alan_ap::{ErrorCode, Fid, FileKind, FileServer, OpenMode, Qid, Stat, export_file_server};
use alan_kernel::MountFs;
use anyhow::ensure;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use tokio::io::BufReader;
#[cfg(embedded_guest_mount)]
pub(super) const HELPER: &[u8] = include_bytes!(env!("ALAN_GUEST_MOUNT"));
#[cfg(not(embedded_guest_mount))]
pub(super) const HELPER: &[u8] = &[];
#[cfg(target_os = "macos")]
use std::process::Stdio;
#[cfg(target_os = "macos")]
use std::time::Duration;
use tokio::io::AsyncReadExt;
#[cfg(target_os = "macos")]
use tokio::process::Command;

#[cfg(target_os = "macos")]
pub(super) const IMAGE: &str = "docker.io/library/rust@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900";

#[cfg(target_os = "macos")]
const APPLE_CLI: &str = r#"-R=anchor apple generic and identifier "com.apple.container.cli" and certificate leaf[subject.OU] = "UPBK2H6LZM""#;

impl crate::SystemStorePaths {
    /// Host provisioning location for a canonical project and Guest tier.
    /// Only reviewed archives belong here. Never link to a developer's cache.
    pub fn guest_dependencies(&self, project: &Path, tier: &str) -> Result<PathBuf> {
        ensure!(matches!(tier, "microvm" | "oci"), "invalid Guest tier");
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
        #[cfg(target_os = "linux")]
        let digest = hash::to_hex(&hash::Sha256::digest_bytes(super::linux_guest::BUSYBOX));
        #[cfg(target_os = "macos")]
        let digest = IMAGE.split_once("sha256:").context("unpinned guest")?.1;
        Ok(self
            .service("guest-deps")?
            .join(tier)
            .join(digest)
            .join(key))
    }
}

pub(super) fn stage_dependencies(
    store: &crate::SystemStorePaths,
    project: &Path,
    output: &Path,
    tier: &str,
) -> Result<()> {
    let root = store.guest_dependencies(project, tier)?;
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
        let target = output.join(entry.file_name());
        let mut copy = fs::File::create_new(&target)?;
        std::io::copy(&mut source, &mut copy)?;
        #[cfg(target_os = "linux")]
        if entry.file_name() == "alan-rust.tgz" {
            // Validate exactly the isolated copy Linux will unpack. A request
            // cannot supply or override the Host build's expected digest.
            let expected = option_env!("ALAN_GUEST_RUST_SHA256")
                .context("this Host was built without a verified Guest Rust toolchain")?;
            let (digest, _) = hash::sha256_file(&target)?;
            ensure!(
                hash::to_hex(&digest) == expected,
                "Guest Rust toolchain digest mismatch"
            );
        }
    }
    Ok(())
}

// Return from the reader on overflow. Waiting for exit with a
// full pipe would leave a verbose child blocked until timeout.
async fn read_output(stream: impl tokio::io::AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
    const MAX: u64 = 1 << 20;
    let mut data = Vec::new();
    if stream.take(MAX + 1).read_to_end(&mut data).await? > MAX as usize {
        return Err(std::io::Error::other("guest output exceeded 1 MiB"));
    }
    Ok(data)
}

pub(super) async fn capture(
    child: &mut tokio::process::Child,
    required: ExecutionIsolation,
    backend: &str,
    services: Vec<String>,
) -> Result<ExecResult> {
    let out = child.stdout.take().context("no stdout")?;
    let err = child.stderr.take().context("no stderr")?;
    let (status, stdout, stderr) =
        tokio::try_join!(child.wait(), read_output(out), read_output(err))?;
    let stdout = stdout
        .strip_prefix(b"alan-ready\n")
        .context("offline guest not established")?;
    Ok::<_, anyhow::Error>(ExecResult {
        isolation: alan_agent_protocol::CommandIsolation {
            required: Some(required),
            actual: backend.into(),
            workspace: "disposable CoW".into(),
            services,
        },
        stdout: String::from_utf8_lossy(stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        exit_code: status.code().unwrap_or(-1),
    })
}

pub(super) type ScopedGuestMount = (Arc<MountFs>, alan_service_manager::GuestProjectionGuard);

pub(super) fn guest_scope(
    service: &HostMountService,
    owner: Pid,
) -> Result<(Option<ScopedGuestMount>, Vec<String>)> {
    let projection = service.guest_projection(owner)?;
    let services = projection
        .iter()
        .flat_map(|proj| proj.namespace.describe())
        .map(|(path, _)| path)
        .collect();
    let guest = projection.map(|proj| (Arc::new(MountFs::new(proj.namespace)), proj.guard));
    Ok((guest, services))
}

/// Keep authorization at the Host on both sides of every operation.
/// A revoked read may not leak its in-flight response. Cleanup is always
/// permitted because these projections cannot publish documents.
struct GuestProjection<F> {
    root: Arc<MountFs>,
    authorized: F,
}

impl<F: Fn() -> bool> GuestProjection<F> {
    async fn checked<T>(
        &self,
        op: impl Future<Output = Result<T, ErrorCode>>,
    ) -> Result<T, ErrorCode> {
        if !(self.authorized)() {
            return Err(ErrorCode::NoAccess);
        }
        let result = op.await;
        if !(self.authorized)() {
            return Err(ErrorCode::NoAccess);
        }
        result
    }
}

#[async_trait::async_trait]
impl<F: Fn() -> bool + Send + Sync> FileServer for GuestProjection<F> {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        if !(self.authorized)() {
            return Err(ErrorCode::NoAccess);
        }
        let result = self.root.walk(fid, newfid, names).await;
        if !(self.authorized)() {
            if result.is_ok() {
                let _ = self.root.discard(newfid).await;
            }
            return Err(ErrorCode::NoAccess);
        }
        result
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if mode != OpenMode::Read {
            return Err(ErrorCode::NoAccess);
        }
        self.checked(self.root.open(fid, mode)).await
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let mut stat = self.checked(self.root.stat(fid)).await?;
        stat.writable = false;
        Ok(stat)
    }

    async fn read(&self, fid: Fid, offset: u64, count: u32) -> Result<Vec<u8>, ErrorCode> {
        self.checked(self.root.read(fid, offset, count)).await
    }

    async fn write(&self, _: Fid, _: u64, _: &[u8]) -> Result<u32, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn create(&self, _: Fid, _: Fid, _: &str, _: FileKind) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn remove(&self, _: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.root.clunk(fid).await
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.root.discard(fid).await
    }
}

pub(super) async fn serve_guest(
    read: BufReader<tokio::net::unix::OwnedReadHalf>,
    write: tokio::net::unix::OwnedWriteHalf,
    root: &Arc<MountFs>,
    authorized: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<()> {
    let projection = GuestProjection {
        root: root.clone(),
        authorized,
    };
    export_file_server(Arc::new(projection), read, write).await?;
    Ok(())
}

pub(super) async fn connect_guest(
    socket: &Path,
    root: &Arc<MountFs>,
    authorized: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<()> {
    use std::time::Duration;
    use tokio::io::AsyncBufReadExt;
    use tokio::net::UnixStream;
    // The Apple proxy may accept before the Linux listener
    // is ready. Admit just the first peer to send a frame.
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let Ok(stream) = UnixStream::connect(socket).await else {
            continue;
        };
        let (read, write) = stream.into_split();
        let mut read = BufReader::new(read);
        if !matches!(read.fill_buf().await,Ok(b) if !b.is_empty()) {
            continue;
        }
        return serve_guest(read, write, root, authorized).await;
    }
}

impl CowWorkspaceIsolationAdapter {
    pub(super) fn stage_guest(
        &self,
        owner: Pid,
        mounts: &HostMountService,
        source: String,
        tier: &str,
        files: Vec<(PathBuf, Vec<u8>)>,
    ) -> Result<(input::ArenaInput, String)> {
        let manager = &self.manager;
        let source_grants = &self.source_grants;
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
            adapters::resolve_grant_host_root(mounts, &source).map_err(anyhow::Error::msg)?;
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
        stage_dependencies(&store, &project, &deps, tier)?;
        Ok((input, source))
    }

    #[cfg(target_os = "macos")]
    pub(super) async fn run_guest(
        &self,
        isolation: ExecutionIsolation,
        (owner, grant): (Pid, String),
        service: Arc<HostMountService>,
        command: String,
        files: Vec<(PathBuf, Vec<u8>)>,
        timeout: Duration,
    ) -> anyhow::Result<ExecResult> {
        use std::os::unix::fs::PermissionsExt;

        ensure!(
            isolation == ExecutionIsolation::Microvm,
            "OCI requires Linux"
        );
        let (guest, services) = guest_scope(&service, owner)?;
        ensure!(
            guest.is_none() || !HELPER.is_empty(),
            "scoped microVM requires a Host built with ALAN_GUEST_MOUNT"
        );
        let adapter = self.clone();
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

            let (input, source) = adapter.stage_guest(owner, &mounts, source, "microvm", files)?;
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
                let guard = guest.as_ref().map(|(_, guard)| guard.clone());
                let authorized = move || {
                    service.process_holds_grant(owner, &grant)
                        && (source_grant == grant
                            || service.active_grant_export(&source_grant).is_some())
                        && guard
                            .as_ref()
                            .is_none_or(|guard| service.guest_projection_live(owner, guard))
                };
                ensure!(authorized(), "guest authority revoked");
                let created = create
                    .args([
                        concat!(include_str!("guest-start.sh"), "exec /bin/sh -c \"$1\""),
                        "alan",
                        &command,
                    ])
                    .output()
                    .await?;
                ensure!(created.status.success(), "Apple VM creation failed");
                let broker = async {
                    if let (Some(socket), Some((root, _))) = (&socket, &guest) {
                        connect_guest(socket, root, authorized.clone()).await?;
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
                    capture(&mut child, isolation, "apple-microvm", services).await
                };
                let result = tokio::select! {
                    biased;
                    () = tx.closed() => Err(anyhow::anyhow!("guest cancelled")),
                    () = tokio::time::sleep(timeout) => Err(anyhow::anyhow!("guest timed out")),
                    result = run => result,
                    error = broker => error,
                };
                if let Some((root, _)) = &guest {
                    root.discard_all().await;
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

#[cfg(test)]
#[path = "guest_jit_tests.rs"]
mod jit_tests;
