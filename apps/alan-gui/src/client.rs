//! aP client for one explicitly attached Alan instance.
//!
//! Reads go through the processless client attachment that `alan attach`
//! uses; writes are limited to the owner contracts the Client view allows
//! (`io/input`, `machine/ctl`, `requests/<id>/response`). There is no private
//! RPC, no cache on disk and no direct Host or System Store file access.

use std::sync::Arc;
use std::time::Duration;

use alan_agent_protocol::{InputIntent, InputMode, UserInputRecord};
use alan_ap::{ErrorCode, FileKind, ImportedFileServer, InProcessTransport};
use alan_shell::Shell;
use anyhow::{Context, Result, anyhow, ensure};
use serde_json::Value;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::discovery::{Candidate, HOST_DIR, parse_status};
use crate::model::{
    ActionReceipt, Activity, BranchInfo, Budget, FsEntry, FsPreview, MAX_ACTIONS, MAX_MESSAGES,
    Message, PendingRequest, PlanStep, ProcessNode, RouteEdge, RuntimeNotice, TapeFrame, Usage,
    parse_branch_record, parse_budget, parse_notice, parse_plan, parse_route_log, parse_tape,
    parse_tape_frames, parse_usage,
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
        let root_agent = self
            .root_agent()
            .await
            .unwrap_or_else(|_| agent.to_string());
        let sh = &self.shell;
        let tape = sh
            .cat(&format!("{agent}/machine/tape"))
            .await
            .map_err(|e| anyhow!("read {agent}/machine/tape: {e:?}"))?;
        let ui = |name: &str| format!("{agent}/machine/ui/{name}");
        let activity = Activity::parse(&sh.cat(&ui("activity")).await.unwrap_or_default());
        let output_offset = sh
            .stat(&format!("{agent}/io/output"))
            .await
            .map(|s| s.length)
            .unwrap_or(0);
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
        let queue_paused = queue
            .as_ref()
            .and_then(|q| q.get("paused"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let housekeeping = queue
            .as_ref()
            .and_then(|q| q.get("deferred"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let notice = parse_notice(&sh.cat(&ui("notice")).await.unwrap_or_default());
        let processes = self.processes(&root_agent).await;
        let routes = self.routes().await;
        let branches = self.branches().await;
        let llm_summary = self.llm_summary().await;
        Ok(Snapshot {
            root_agent,
            agent: agent.to_string(),
            activity,
            output_offset,
            messages: parse_tape(&tape, MAX_MESSAGES),
            tape_frames: parse_tape_frames(&tape, MAX_MESSAGES),
            actions: self.actions(agent).await,
            requests: self.pending_requests(agent).await,
            plan: parse_plan(&sh.cat(&ui("plan")).await.unwrap_or_default()),
            usage: parse_usage(&sh.cat(&ui("usage")).await.unwrap_or_default()),
            budget: parse_budget(&sh.cat(&ui("budget")).await.unwrap_or_default()),
            queue_pending,
            queue_paused,
            housekeeping,
            notice,
            grants: self.grants().await,
            processes,
            routes,
            branches,
            llm_summary,
        })
    }

    async fn processes(&self, root_agent: &str) -> Vec<ProcessNode> {
        let root_pid = root_agent
            .rsplit('/')
            .next()
            .and_then(|p| p.parse::<u64>().ok());
        let entries = self.shell.ls("/agent").await.unwrap_or_default();
        let mut pids: Vec<u64> = entries
            .into_iter()
            .filter_map(|name| name.trim().parse::<u64>().ok())
            .collect();
        if let Some(rp) = root_pid
            && !pids.contains(&rp)
        {
            pids.push(rp);
        }
        pids.sort_unstable();
        if let Some(rp) = root_pid {
            pids.sort_by_key(|&pid| (pid != rp, pid));
        }

        let mut nodes = Vec::new();
        for pid in pids.into_iter().take(32) {
            let base = format!("/proc/{pid}");
            let status = lossy(self.shell.cat(&format!("{base}/status")).await)
                .trim()
                .to_string();
            let parent_pid = lossy(self.shell.cat(&format!("{base}/parent")).await)
                .trim()
                .parse::<u64>()
                .ok();
            let cred = lossy(self.shell.cat(&format!("{base}/credentials")).await)
                .trim()
                .to_string();
            let is_root = Some(pid) == root_pid;
            let isolation = if is_root {
                "root".to_string()
            } else if cred.is_empty() || cred == "system" {
                "subagent".to_string()
            } else {
                cred
            };
            let title = if is_root {
                "Root".to_string()
            } else {
                "Subagent".to_string()
            };
            nodes.push(ProcessNode {
                pid,
                agent_path: format!("/agent/{pid}"),
                parent_pid,
                status: if status.is_empty() {
                    "unknown".into()
                } else {
                    status
                },
                isolation,
                title,
            });
        }
        nodes
    }

    async fn routes(&self) -> Vec<RouteEdge> {
        let Ok(bytes) = self.shell.cat("/mnt/route/log").await else {
            return Vec::new();
        };
        parse_route_log(&bytes, 24)
    }

    async fn branches(&self) -> Vec<BranchInfo> {
        let Ok(entries) = self.shell.ls("/mnt/branch/branches").await else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for id in entries
            .iter()
            .map(|e| e.trim())
            .filter(|e| !e.is_empty())
            .take(16)
        {
            if let Ok(bytes) = self.shell.cat(&format!("/mnt/branch/branches/{id}")).await {
                out.push(parse_branch_record(id, &bytes));
            }
        }
        out
    }

    async fn llm_summary(&self) -> Vec<String> {
        let mut summary = Vec::new();
        for (dir, label) in [
            ("/mnt/llm/accounts", "accounts"),
            ("/mnt/llm/pools", "pools"),
            ("/mnt/llm/connections", "connections"),
        ] {
            let Ok(entries) = self.shell.ls(dir).await else {
                continue;
            };
            let names: Vec<String> = entries
                .into_iter()
                .map(|e| e.trim().to_string())
                .filter(|e| !e.is_empty())
                .take(8)
                .collect();
            if !names.is_empty() {
                summary.push(format!("{label}: {}", names.join(", ")));
            }
        }
        summary
    }

    /// Bounded read-only directory listing for the Namespace `Files` browser.
    pub async fn list_dir(&self, path: &str) -> Result<Vec<FsEntry>> {
        let clean = if path == "/" {
            "/"
        } else {
            path.trim_end_matches('/')
        };
        let names = self
            .shell
            .ls(clean)
            .await
            .map_err(|e| anyhow!("ls {clean}: {e:?}"))?;
        let mut entries = Vec::new();
        for name in names
            .into_iter()
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .take(96)
        {
            let child_path = if clean == "/" {
                format!("/{name}")
            } else {
                format!("{clean}/{name}")
            };
            let is_dir = self
                .shell
                .stat(&child_path)
                .await
                .is_ok_and(|s| s.qid.kind == FileKind::Dir);
            entries.push(FsEntry {
                name,
                path: child_path,
                is_dir,
            });
        }
        entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
        Ok(entries)
    }

    /// Bounded 16KB preview for a selected namespace file without reading full file.
    pub async fn read_preview(&self, path: &str) -> Result<FsPreview> {
        const MAX_PREVIEW: usize = 16 * 1024;
        const READ_LIMIT: u64 = (MAX_PREVIEW + 1) as u64;
        const PREVIEW_TIMEOUT: Duration = Duration::from_secs(3);
        let bytes = match self
            .shell
            .read_range_bounded(path, 0, None, READ_LIMIT, PREVIEW_TIMEOUT)
            .await
        {
            Ok(bytes) => bytes,
            Err(ErrorCode::BadRequest) => self
                .shell
                .read_range_bounded(path, 0, Some(READ_LIMIT), READ_LIMIT, PREVIEW_TIMEOUT)
                .await
                .map_err(|e| anyhow!("preview {path}: {e:?}"))?,
            Err(err) => return Err(anyhow!("preview {path}: {err:?}")),
        };
        let truncated = bytes.len() > MAX_PREVIEW;
        let slice = if truncated {
            &bytes[..MAX_PREVIEW]
        } else {
            &bytes[..]
        };
        Ok(FsPreview {
            path: path.to_string(),
            content: String::from_utf8_lossy(slice).into_owned(),
            truncated,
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

    pub async fn continue_queue(&self, agent: &str) -> Result<()> {
        self.write(&format!("{agent}/machine/ctl"), b"queue-v1 continue")
            .await
    }

    pub async fn rollback(&self, agent: &str, turns: usize) -> Result<()> {
        ensure!(turns > 0, "rollback requires at least 1 turn");
        self.write(
            &format!("{agent}/machine/ctl"),
            format!("rollback {turns}").as_bytes(),
        )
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
    pub root_agent: String,
    pub agent: String,
    pub activity: Activity,
    pub output_offset: u64,
    pub messages: Vec<Message>,
    pub tape_frames: Vec<TapeFrame>,
    pub actions: Vec<ActionReceipt>,
    pub requests: Vec<PendingRequest>,
    pub plan: Vec<PlanStep>,
    pub usage: Option<Usage>,
    pub budget: Option<Budget>,
    pub queue_pending: usize,
    pub queue_paused: bool,
    pub housekeeping: bool,
    pub notice: Option<RuntimeNotice>,
    pub grants: Vec<String>,
    pub processes: Vec<ProcessNode>,
    pub routes: Vec<RouteEdge>,
    pub branches: Vec<BranchInfo>,
    pub llm_summary: Vec<String>,
}
