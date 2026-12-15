//! Offline Rust checks in a disposable Apple VM. Host-owned preparation and
//! cleanup outlive the caller if its Tool Process gets cancelled.
use super::*;
use alan_agent_engine::tools::ExecResult;
use anyhow::ensure;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const IMAGE: &str = "docker.io/library/rust@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900";

const APPLE_CLI: &str = r#"-R=anchor apple generic and identifier "com.apple.container.cli" and certificate leaf[subject.OU] = "UPBK2H6LZM""#;

impl CowWorkspaceManager {
    pub(super) async fn check_in_microvm(
        &self,
        owner: Pid,
        command: String,
        files: Vec<(PathBuf, Vec<u8>)>,
        timeout: Duration,
    ) -> anyhow::Result<ExecResult> {
        let manager = self.clone();
        let (input, cli) = tokio::task::spawn_blocking(move || {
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

            let instance = manager
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .instance_dir
                .clone();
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
            Ok::<_, anyhow::Error>((input, cli))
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
                ensure!(!tree.contains(':'), "unsupported volume path");
                let name = format!("alan-check-{}", uuid::Uuid::new_v4());
                let cached = apple().args(["image", "inspect", IMAGE]).output().await?;
                ensure!(
                    cached.status.success(),
                    "microVM requires Apple container with cached image {IMAGE}"
                );
                ensure!(!tx.is_closed(), "guest cancelled");
                let created = apple()
                    .args(["create", "--name", &name, "--network", "none", "--no-dns"])
                    .args([
                        "--cap-drop",
                        "ALL",
                        "--cpus",
                        "1",
                        "--memory",
                        "768M",
                        "--volume",
                    ])
                    .arg(format!("{tree}:/workspace"))
                    .args([
                        "--workdir",
                        "/workspace",
                        "--entrypoint",
                        "/bin/sh",
                        IMAGE,
                        "-ec",
                        r#"test "$(uname -s)" = Linux
                           test "$(ls /sys/class/net)" = lo
                           grep -q '^CapEff:[[:space:]]*0*$' /proc/self/status
                           printf 'alan-ready\n'
                           exec /bin/sh -c "$1""#,
                        "alan",
                        &command,
                    ])
                    .output()
                    .await?;
                ensure!(created.status.success(), "Apple VM creation failed");
                let run = async {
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
                };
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
