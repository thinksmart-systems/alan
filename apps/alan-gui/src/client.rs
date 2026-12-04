//! aP client for one explicitly attached Alan instance.
//!
//! Reads go through the processless client attachment that `alan attach`
//! uses; writes are limited to the owner contracts the Client view allows
//! (`io/input`, `machine/ctl`, `requests/<id>/response`). There is no private
//! RPC, no cache on disk and no direct Host or System Store file access.

use std::sync::Arc;
use std::time::Duration;

use alan_agent_protocol::{InputIntent, InputMode, UserInputRecord};
use alan_ap::{ErrorCode, ImportedFileServer, InProcessTransport};
use alan_shell::Shell;
use anyhow::{Context, Result, anyhow, ensure};
use serde_json::Value;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::discovery::{Candidate, HOST_DIR, parse_status};
use crate::model::{
    ActionReceipt, Activity, Budget, MAX_ACTIONS, MAX_MESSAGES, Message, PendingRequest, PlanStep,
    Usage, parse_budget, parse_plan, parse_tape, parse_usage,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const ROOT_PID_PATH: &str = "/mnt/service-manager/units/root-agent/pid";
const MAX_REQUESTS: usize = 32;

/// A live aP session bound to one Host boot.
#[derive(Clone)]
pub struct Session {
    pub shell: Shell,
    pub boot_id: String,
}

/// Connect with the same handshake and identity checks as the CLI.
pub async fn attach(candidate: &Candidate) -> Result<Session> {
    tokio::time::timeout(CONNECT_TIMEOUT, async {
        let host = candidate.runtime_dir.join(HOST_DIR);
        let mut stream = UnixStream::connect(host.join("namespace.ap.sock"))
            .await
            .context("connect to the instance socket")?;
        // Re-read status after connecting so a replaced Host is never trusted.
        let status = parse_status(&std::fs::read(host.join("host.json"))?)
            .map_err(|r| anyhow!("instance is not attachable ({r:?})"))?;
        ensure!(
            status.boot_id == candidate.status.boot_id,
            "instance restarted since it was listed"
        );
        let request = br#"{"op":"attach_client"}"#;
        stream.write_u32(request.len() as u32).await?;
        stream.write_all(request).await?;
        let (read, write) = stream.into_split();
        let imported = Arc::new(ImportedFileServer::new(BufReader::new(read), write));
        let shell = Shell::new(InProcessTransport::new(imported));
        let boot = text(&shell, "/proc/host/boot_id").await?;
        ensure!(boot == status.boot_id, "namespace boot identity differs");
        ensure!(
            text(&shell, "/proc/host/state").await? == "ready",
            "namespace is not ready"
        );
        Ok(Session {
            shell,
            boot_id: status.boot_id,
        })
    })
    .await
    .context("timed out attaching")?
}

async fn text(shell: &Shell, path: &str) -> Result<String> {
    let bytes = shell
        .cat(path)
        .await
        .map_err(|e| anyhow!("read {path}: {e:?}"))?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_string())
}

fn lossy(result: Result<Vec<u8>, ErrorCode>) -> String {
    result
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

impl Session {
    /// Pin `/agent/root` to the concrete Root pid, as the TUI does for writes.
    pub async fn root_agent(&self) -> Result<String> {
        let pid = text(&self.shell, ROOT_PID_PATH).await?;
        ensure!(
            !pid.is_empty() && pid.chars().all(|c| c.is_ascii_digit()),
            "Root Agent pid unavailable"
        );
        Ok(format!("/agent/{pid}"))
    }

    /// One bounded, coherent-enough read of everything the workbench shows.
    pub async fn snapshot(&self, agent: &str) -> Result<Snapshot> {
        let sh = &self.shell;
        let tape = sh
            .cat(&format!("{agent}/machine/tape"))
            .await
            .map_err(|e| anyhow!("read {agent}/machine/tape: {e:?}"))?;
        let ui = |name: &str| format!("{agent}/machine/ui/{name}");
        let activity = Activity::parse(&sh.cat(&ui("activity")).await.unwrap_or_default());
        let queue = sh
            .cat(&ui("queue"))
            .await
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let queue_pending = queue
            .as_ref()
            .and_then(|q| q.get("pending_submission_ids"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let housekeeping = queue
            .as_ref()
            .and_then(|q| q.get("deferred"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(Snapshot {
            agent: agent.to_string(),
            activity,
            messages: parse_tape(&tape, MAX_MESSAGES),
            actions: self.actions(agent).await,
            requests: self.pending_requests(agent).await,
            plan: parse_plan(&sh.cat(&ui("plan")).await.unwrap_or_default()),
            usage: parse_usage(&sh.cat(&ui("usage")).await.unwrap_or_default()),
            budget: parse_budget(&sh.cat(&ui("budget")).await.unwrap_or_default()),
            queue_pending,
            housekeeping,
            grants: self.grants().await,
        })
    }

    async fn actions(&self, agent: &str) -> Vec<ActionReceipt> {
        let mut ids = self.numbered(&format!("{agent}/actions"), 'a').await;
        if ids.len() > MAX_ACTIONS {
            ids.drain(..ids.len() - MAX_ACTIONS);
        }
        let mut out = Vec::with_capacity(ids.len());
        for (id, _) in ids {
            let base = format!("{agent}/actions/{id}");
            let sh = &self.shell;
            let status = lossy(sh.cat(&format!("{base}/status")).await);
            if status.is_empty() {
                continue;
            }
            out.push(ActionReceipt::from_files(
                &id,
                &lossy(sh.cat(&format!("{base}/name")).await),
                &status,
                &lossy(sh.cat(&format!("{base}/result")).await),
            ));
        }
        out
    }

    async fn pending_requests(&self, agent: &str) -> Vec<PendingRequest> {
        let mut out = Vec::new();
        for (id, _) in self.numbered(&format!("{agent}/requests"), 'r').await {
            let base = format!("{agent}/requests/{id}");
            let sh = &self.shell;
            if lossy(sh.cat(&format!("{base}/status")).await).trim() != "pending" {
                continue;
            }
            out.push(PendingRequest::from_files(
                &id,
                &lossy(sh.cat(&format!("{base}/kind")).await),
                &lossy(sh.cat(&format!("{base}/prompt")).await),
                &lossy(sh.cat(&format!("{base}/options")).await),
            ));
            if out.len() >= MAX_REQUESTS {
                break;
            }
        }
        out
    }

    /// Visible Host Mount grants as namespace identity only, never host paths.
    async fn grants(&self) -> Vec<String> {
        let Ok(ids) = self.shell.ls("/mnt/host-mount/grants").await else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for id in ids
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .take(16)
        {
            let path = format!("/mnt/host-mount/grants/{id}/record");
            let Ok(v) = self
                .shell
                .cat(&path)
                .await
                .map_err(|_| ())
                .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|_| ()))
            else {
                continue;
            };
            let field = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
            if v.get("active").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let ns = field("namespace_path").unwrap_or_else(|| id.to_string());
            let access = field("access").unwrap_or_else(|| "unknown".into());
            out.push(format!("{ns} · {access}"));
        }
        out
    }

    /// Directory entries like `a0, a1 …` sorted numerically.
    async fn numbered(&self, dir: &str, prefix: char) -> Vec<(String, u64)> {
        let mut ids: Vec<(String, u64)> = self
            .shell
            .ls(dir)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|name| {
                let n = name.strip_prefix(prefix)?.parse::<u64>().ok()?;
                Some((name, n))
            })
            .collect();
        ids.sort_by_key(|(_, n)| *n);
        ids
    }

    /// Submit one prompt exactly as the terminal composer does.
    pub async fn submit(&self, agent: &str, body: &str, mode: InputMode) -> Result<()> {
        let record = UserInputRecord::new(InputIntent::Agent, mode, body);
        let payload = record.encode_payload()?;
        self.write(&format!("{agent}/io/input"), &payload).await
    }

    /// Answer a pending request; the owner rejects stale or terminal requests.
    pub async fn respond(&self, agent: &str, request_id: &str, bytes: &[u8]) -> Result<()> {
        ensure!(
            request_id.starts_with('r') && request_id[1..].chars().all(|c| c.is_ascii_digit()),
            "invalid request id"
        );
        self.write(&format!("{agent}/requests/{request_id}/response"), bytes)
            .await
    }

    pub async fn interrupt(&self, agent: &str) -> Result<()> {
        self.write(&format!("{agent}/machine/ctl"), b"interrupt")
            .await
    }

    async fn write(&self, path: &str, bytes: &[u8]) -> Result<()> {
        self.shell
            .write(path, bytes)
            .await
            .map_err(|e| anyhow!("write {path}: {e:?}"))
    }
}

/// Immutable view handed to the UI thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub agent: String,
    pub activity: Activity,
    pub messages: Vec<Message>,
    pub actions: Vec<ActionReceipt>,
    pub requests: Vec<PendingRequest>,
    pub plan: Vec<PlanStep>,
    pub usage: Option<Usage>,
    pub budget: Option<Budget>,
    pub queue_pending: usize,
    pub housekeeping: bool,
    pub grants: Vec<String>,
}
