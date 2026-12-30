//! aP client for one explicitly attached Alan instance.
//!
//! Reads go through the processless client attachment that `alan attach`
//! uses; writes are limited to the owner contracts the Client view allows
//! (`io/input`, `machine/ctl`, `requests/<id>/response`). There is no private
//! RPC, no cache on disk and no direct Host or System Store file access.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use alan_agent_protocol::UiQueueSnapshot;
use alan_ap::{ErrorCode, FileKind, ImportedFileServer, InProcessTransport};
use alan_shell::Shell;
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::discovery::{Candidate, inspect_live, socket_path};
use crate::model::{
    ActionReceipt, Activity, BranchInfo, Budget, FsEntry, FsPreview, LIVE_RECEIPTS, LIVE_RECORDS,
    Message, MountedGrantRef, PendingRequest, PlanStep, PoolLiveStatus, ProcessNode, RouteEdge,
    RoutingEvent, RuntimeNotice, TapeFrame, TurnTelemetry, Usage, build_turn_telemetry,
    grant_record_matches, parse_branch_record, parse_budget, parse_llm_events, parse_notice,
    parse_plan, parse_pool_status, parse_route_log, parse_system1, parse_tape, parse_tape_frames,
    parse_ui_models, parse_usage, tag_current_turn_actions,
};

mod actions;
mod activity;
use activity::WorkState;
mod grants;
pub use actions::{OpenedSession, close_session_sync, open_session_sync};
pub(crate) use actions::{ResumeRejected, ResumeSelection, fresh_uuid_v4, launch_session_sync};
pub use grants::HostMountGrantItem;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const ROOT_PID_PATH: &str = "/mnt/service-manager/units/root-agent/pid";
const MAX_REQUESTS: usize = 32;
const MAX_LOCAL_RESPONSE_BYTES: usize = 64 * 1024;
static OP_SEQ: AtomicU64 = AtomicU64::new(1);

/// A live aP session bound to one Host boot.
#[derive(Clone)]
pub struct Session {
    pub shell: Shell,
    pub boot_id: String,
    pub runtime_dir: PathBuf,
}

/// Connect with the same handshake and identity checks as the CLI.
pub async fn attach(candidate: &Candidate) -> Result<Session> {
    tokio::time::timeout(CONNECT_TIMEOUT, async {
        let mut stream = UnixStream::connect(candidate.socket_path())
            .await
            .context("connect to the instance socket")?;
        // Re-read status after connecting so a replaced Host is never trusted.
        let status = inspect_live(&candidate.runtime_dir)
            .map_err(|r| anyhow!("instance is not attachable ({r:?})"))?
            .status;
        ensure!(
            status.boot_id == candidate.status.boot_id && status.pid == candidate.status.pid,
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
            runtime_dir: candidate.runtime_dir.clone(),
        })
    })
    .await
    .context("timed out attaching")?
}

#[derive(Deserialize)]
struct LocalMountResponse {
    operation_id: Option<String>,
    boot_id: String,
    grant: Option<HostGrantDto>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct HostGrantDto {
    id: String,
    namespace_path: String,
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
        let root = self.root_agent().await;
        let root_known = root.is_ok();
        let root_agent = root.unwrap_or_else(|_| agent.to_string());
        let sh = &self.shell;
        let events = sh.cat(&format!("{agent}/events")).await.unwrap_or_default();
        let tape = match sh.cat(&format!("{agent}/machine/tape")).await {
            Ok(bytes) => bytes,
            Err(_) if root_known && agent != root_agent => {
                return self.unavailable_child(agent, root_agent).await;
            }
            Err(e) => bail!("read {agent}/machine/tape: {e:?}"),
        };
        let ui = |name: &str| format!("{agent}/machine/ui/{name}");
        let WorkState {
            activity,
            queue,
            delegation,
            external_progress,
        } = self.work_state(agent).await;
        let output_offset = sh
            .stat(&format!("{agent}/io/output"))
            .await
            .map(|s| s.length)
            .unwrap_or(0);
        let notice = parse_notice(&sh.cat(&ui("notice")).await.unwrap_or_default());
        let (mut processes, coverage) = self.processes(&root_agent).await;
        let root_pid = root_agent
            .strip_prefix("/agent/")
            .and_then(|s| s.parse::<u64>().ok());
        // Independent scoped sessions (`parent_pid == None`, `agent != root_agent`)
        // do not share the canonical Root's `/mnt/work` project catalog.
        let belongs_to_root_tree = agent == root_agent
            || root_pid.is_some_and(|rp| {
                processes
                    .iter()
                    .any(|p| p.agent_path == agent && p.parent_pid == Some(rp))
            });
        let (project_root, mut completed, work, dispatches) = if root_known && belongs_to_root_tree
        {
            self.project_work(&root_agent, &mut processes).await
        } else {
            Default::default()
        };
        if root_agent != agent {
            completed.clear();
        }
        let routes = self.routes().await;
        let branches = self.branches().await;
        let (llm_summary, pool_statuses, llm_events) = self.llm_routing().await;
        let (mut messages, tape_inputs) = crate::model::tape_with_ids(&tape, LIVE_RECORDS);
        let tape_frames = parse_tape_frames(&tape, LIVE_RECORDS);
        let (mut actions, action_count) = self.actions(agent, &mut completed, &mut messages).await;
        tag_current_turn_actions(&mut actions, &tape, &events);
        let (requests, requests_complete) = self.pending_requests(agent).await;
        let plan = parse_plan(&sh.cat(&ui("plan")).await.unwrap_or_default());
        let models = sh.cat(&ui("models")).await.unwrap_or_default();
        let (next_model, active_model, last_generation, model_catalog) =
            parse_ui_models(&models, agent);
        let system1 = parse_system1(&sh.cat(&ui("system1")).await.unwrap_or_default());
        let usage = parse_usage(&sh.cat(&ui("usage")).await.unwrap_or_default());
        let budget = parse_budget(&sh.cat(&ui("budget")).await.unwrap_or_default());
        let grant_items = self.grant_items().await;
        let grants: Vec<String> = grant_items
            .iter()
            .map(HostMountGrantItem::legacy_summary)
            .collect();
        let command = match alan_agent_protocol::CommandIsolation::path_for(agent) {
            Some(path) => sh
                .cat(&path)
                .await
                .ok()
                .and_then(|v| serde_json::from_slice(&v).ok()),
            None => None,
        };
        let telemetry = build_turn_telemetry(
            usage.as_ref(),
            budget.as_ref(),
            &tape_frames,
            &actions,
            &branches,
            &grants,
        );
        Ok(Snapshot {
            project_root,
            dispatches,
            completed,
            work,
            root_known,
            census_listed: root_known && coverage.listed,
            census_complete: root_known && coverage.complete,
            queue,
            delegation,
            external_progress,
            requests_complete,
            continuity: sh.cat(&ui("continuity")).await.ok().and_then(|bytes| {
                alan_agent_protocol::continuity::Observation::parse(&bytes, &self.boot_id, agent)
            }),
            history: crate::session_snapshot::read_history_continuity(
                self,
                agent,
                root_known && root_agent == agent,
            )
            .await,
            root_agent,
            agent: agent.to_string(),
            activity,
            output_offset,
            messages,
            tape_frames,
            tape_inputs,
            tape_hash: crate::model::content_hash(&tape),
            actions,
            action_count,
            requests,
            plan,
            next_model,
            active_model,
            last_generation,
            model_catalog,
            system1,
            usage,
            budget,
            telemetry,
            command,
            notice,
            browser: crate::browser::ap_client::read_status(sh).await,

            grants,
            grant_items,
            processes,
            routes,
            branches,
            llm_summary,
            pool_statuses,
            llm_events,
            ..Default::default()
        })
    }

    // A missing child Tape says nothing about its siblings or the Host connection.
    async fn unavailable_child(&self, agent: &str, root_agent: String) -> Result<Snapshot> {
        let pid = agent
            .strip_prefix("/agent/")
            .and_then(|s| s.parse::<u64>().ok())
            .context("Invalid child identity")?;
        let (processes, coverage) = self.processes(&root_agent).await;
        let status = self.shell.cat(&format!("/proc/{pid}/status")).await;
        let exited = match status {
            Ok(bytes) => String::from_utf8_lossy(&bytes).trim() == "exited",
            Err(ErrorCode::NotFound) => {
                coverage.complete && !processes.iter().any(|p| p.pid == pid)
            }
            Err(_) => false,
        };
        Ok(Snapshot {
            agent: agent.into(),
            root_agent,
            root_known: true,
            processes,
            census_listed: coverage.listed,
            census_complete: coverage.complete,
            child_issue: Some(if exited {
                ChildIssue::Exited
            } else {
                ChildIssue::Unavailable
            }),
            ..Default::default()
        })
    }

    // This Host census includes the selected process so its coverage never
    // depends on where the keyboard was when the read started.
    pub(crate) async fn process_details(&self) -> Result<(Vec<Peer>, bool)> {
        let sh = &self.shell;
        let root = self.root_agent().await?;
        let (processes, coverage) = self.processes(&root).await;
        let mut peers = Vec::new();
        for p in processes.iter().take(PROCESS_DETAIL_LIMIT) {
            let path = &p.agent_path;
            // A decision must not inherit the previous turn's active id.
            // The Host rechecks this request's review token when we answer.
            let (requests, requests_complete) = self.pending_requests(path).await;
            let WorkState {
                activity,
                queue,
                delegation,
                external_progress,
            } = self.work_state(path).await;

            let tape = format!("{path}/machine/tape");
            let messages = match sh.stat(&tape).await {
                Ok(stat) if stat.length > 0 => {
                    let (offset, length) = peer_tape_range(stat.length);
                    sh.read_range_bounded(
                        &tape,
                        offset,
                        Some(length),
                        PEER_TAPE_LIMIT,
                        Duration::from_secs(2),
                    )
                    .await
                    .map(|tape| parse_tape(&tape, 6))
                    .unwrap_or_default()
                }
                _ => Vec::new(),
            };
            peers.push(Peer {
                continuity: sh
                    .cat(&format!("{path}/machine/ui/continuity"))
                    .await
                    .ok()
                    .and_then(|bytes| {
                        alan_agent_protocol::continuity::Observation::parse(
                            &bytes,
                            &self.boot_id,
                            path,
                        )
                    }),
                path: path.clone(),
                queue,
                delegation,
                external_progress,
                requests_complete,
                activity,
                requests,
                messages,
            });
        }
        Ok((peers, coverage.complete))
    }

    async fn processes(&self, root_agent: &str) -> (Vec<ProcessNode>, ProcessCoverage) {
        let root_pid = root_agent
            .rsplit('/')
            .next()
            .and_then(|p| p.parse::<u64>().ok());
        let entries = self.shell.ls("/agent").await;
        let listed = entries.is_ok();
        let entries = entries.unwrap_or_default();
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

        // The /agent listing is already scoped to this client. Bound the extra
        // per-process reads without dropping discoverable targets from Quick Open.
        let complete = listed && pids.len() <= PROCESS_DETAIL_LIMIT;
        let mut nodes = Vec::new();
        for (index, pid) in pids.into_iter().enumerate() {
            if index >= PROCESS_DETAIL_LIMIT {
                nodes.push(ProcessNode {
                    pid,
                    agent_path: format!("/agent/{pid}"),
                    parent_pid: None,
                    status: "unknown".into(),
                    title: "Agent".into(),
                });
                continue;
            }
            let base = format!("/proc/{pid}");
            let status = lossy(self.shell.cat(&format!("{base}/status")).await)
                .trim()
                .to_string();
            let parent_pid = lossy(self.shell.cat(&format!("{base}/parent")).await)
                .trim()
                .parse::<u64>()
                .ok();
            let title = self.process_title(pid, Some(pid) == root_pid).await;
            nodes.push(ProcessNode {
                pid,
                agent_path: format!("/agent/{pid}"),
                parent_pid,
                status: if status.is_empty() {
                    "unknown".into()
                } else {
                    status
                },
                title,
            });
        }
        (nodes, ProcessCoverage { listed, complete })
    }

    async fn routes(&self) -> Vec<RouteEdge> {
        let Ok(bytes) = self.shell.cat("/mnt/route/log").await else {
            return Vec::new();
        };
        parse_route_log(&bytes, 24)
    }

    async fn branches(&self) -> Vec<BranchInfo> {
        let selected_path = "/mnt/branch/selected";
        let before = self.shell.cat(selected_path).await.ok();
        let selected = before
            .as_deref()
            .map(|bytes| parse_branch_record("", bytes));
        let mut ids = self
            .shell
            .ls("/mnt/branch/branches")
            .await
            .unwrap_or_default();
        if let Some(s) = &selected {
            ids.insert(0, s.name.clone());
        }
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for id in ids
            .iter()
            .filter(|id| {
                !id.is_empty()
                    && id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                    && seen.insert(*id)
            })
            .take(16)
        {
            if let Ok(bytes) = self.shell.cat(&format!("/mnt/branch/branches/{id}")).await {
                let b = parse_branch_record(id, &bytes);
                if b.name == *id {
                    out.push(b);
                }
            }
        }
        // selected lacks delivery. Never merge fields from different revisions.
        let after = self.shell.cat(selected_path).await.ok();
        let stable = selected.as_ref().filter(|_| before == after);
        for b in &mut out {
            if b.status == "selected"
                && !stable.is_some_and(|s| {
                    s.name == b.name
                        && s.root.is_some()
                        && s.root == b.root
                        && s.workspace_ref == b.workspace_ref
                })
            {
                b.status = "selection unknown".into();
            }
        }
        out
    }

    async fn llm_routing(&self) -> (Vec<String>, Vec<PoolLiveStatus>, Vec<RoutingEvent>) {
        let mut summary = Vec::new();
        let mut pool_statuses = Vec::new();
        for (dir, label) in [
            ("/mnt/llm/accounts", "accounts"),
            ("/mnt/llm/pools", "pools"),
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
            if label == "pools" {
                for pool in &names {
                    if let Ok(bytes) = self
                        .shell
                        .cat(&format!("/mnt/llm/pools/{pool}/status"))
                        .await
                        && let Some(status) = parse_pool_status(&bytes)
                    {
                        pool_statuses.push(status);
                    }
                }
            }
            if !names.is_empty() {
                summary.push(format!("{label}: {}", names.join(", ")));
            }
        }
        let llm_events = match self.shell.stat("/mnt/llm/events").await {
            Ok(stat) if stat.length > 0 => {
                let start = stat.length.saturating_sub(16 * 1024);
                let len = stat.length - start;
                self.shell
                    .read_range_bounded(
                        "/mnt/llm/events",
                        start,
                        Some(len),
                        len,
                        Duration::from_secs(1),
                    )
                    .await
                    .map(|bytes| parse_llm_events(&bytes, 8))
                    .unwrap_or_default()
            }
            _ => Vec::new(),
        };
        (summary, pool_statuses, llm_events)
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

    async fn pending_requests(&self, agent: &str) -> (Vec<PendingRequest>, bool) {
        let mut out = Vec::new();
        let Some(entries) = self.numbered(&format!("{agent}/requests"), 'r').await else {
            return (out, false);
        };
        let mut complete = true;
        for (id, _) in entries {
            let base = format!("{agent}/requests/{id}");
            let sh = &self.shell;
            match sh.cat(&format!("{base}/review")).await {
                Ok(bytes) => {
                    match serde_json::from_slice::<alan_agent_protocol::continuity::Review>(&bytes)
                    {
                        Ok(r) if r.status == "pending" && !r.kind.is_empty() => {
                            let mut request =
                                PendingRequest::from_files(&id, &r.kind, &r.prompt, &r.options);
                            request.review = Some(r.token);
                            out.push(request);
                            if out.len() >= MAX_REQUESTS {
                                complete = false;
                                break;
                            }
                        }
                        Ok(r) if r.status != "pending" => {}
                        _ => complete = false,
                    }
                    continue;
                }
                Err(ErrorCode::NotFound) => {}
                Err(_) => {
                    complete = false;
                    continue;
                }
            }
            let Ok(status) = sh.cat(&format!("{base}/status")).await else {
                complete = false;
                continue;
            };
            if String::from_utf8_lossy(&status).trim() != "pending" {
                continue;
            }
            out.push(PendingRequest::from_files(
                &id,
                &lossy(sh.cat(&format!("{base}/kind")).await),
                &lossy(sh.cat(&format!("{base}/prompt")).await),
                &lossy(sh.cat(&format!("{base}/options")).await),
            ));
            if out.len() >= MAX_REQUESTS {
                complete = false;
                break;
            }
        }
        (out, complete)
    }

    /// Directory entries like `a0, a1 …` sorted numerically.
    pub(crate) async fn numbered(&self, dir: &str, prefix: char) -> Option<Vec<(String, u64)>> {
        let mut ids: Vec<(String, u64)> = self
            .shell
            .ls(dir)
            .await
            .ok()?
            .into_iter()
            .filter_map(|name| {
                let n = name.strip_prefix(prefix)?.parse::<u64>().ok()?;
                Some((name, n))
            })
            .collect();
        ids.sort_by_key(|(_, n)| *n);
        Some(ids)
    }

    pub async fn has_active_grant(
        &self,
        grant_id: &str,
        namespace_path: &str,
        read_write: bool,
    ) -> bool {
        let path = format!("/mnt/host-mount/grants/{grant_id}/record");
        let Ok(bytes) = self.shell.cat(&path).await else {
            return false;
        };
        grant_record_matches(&bytes, namespace_path, read_write)
    }

    /// Submit an explicit Host directory mount through Host Mount Service, returning
    /// only the opaque `/mnt/...` namespace grant reference (never raw Host paths).
    pub async fn mount_host_path(
        &self,
        host_path: &Path,
        read_write: bool,
    ) -> Result<MountedGrantRef> {
        let op_id = fresh_uuid_v4();
        let req = serde_json::json!({
            "op": "mount_project",
            "operation_id": op_id,
            "expected_boot": self.boot_id,
            "host_path": host_path,
            "access": if read_write { "read_write" } else { "read_only" },
        });
        let req_bytes = serde_json::to_vec(&req)?;
        let sock_path = socket_path(&self.runtime_dir);
        let resp: LocalMountResponse = tokio::time::timeout(CONNECT_TIMEOUT, async {
            let mut stream = UnixStream::connect(&sock_path)
                .await
                .context("connect to Host socket for mount")?;
            stream.write_u32(req_bytes.len() as u32).await?;
            stream.write_all(&req_bytes).await?;
            let len = stream.read_u32().await? as usize;
            ensure!(
                len <= MAX_LOCAL_RESPONSE_BYTES,
                "Host mount response too large"
            );
            let mut buf = vec![0u8; len];
            stream.read_exact(&mut buf).await?;
            serde_json::from_slice(&buf).context("decode Host mount response")
        })
        .await
        .context("timed out waiting for Host Mount Service")??;

        ensure!(
            resp.boot_id == self.boot_id && resp.operation_id.as_deref() == Some(op_id.as_str()),
            "Host mount response belongs to another boot or operation"
        );
        if let Some(err) = resp.error {
            bail!("{err}");
        }
        let grant = resp
            .grant
            .context("Host Mount Service returned no grant record")?;
        ensure!(
            grant.namespace_path.starts_with("/mnt/"),
            "Host mount returned non-namespace path"
        );
        Ok(MountedGrantRef {
            grant_id: grant.id,
            namespace_path: grant.namespace_path,
            read_write,
        })
    }

    /// Check whether an agent path currently refers to a live process on this boot.
    pub async fn agent_live(&self, agent: &str) -> bool {
        if !is_valid_agent_path(agent) {
            return false;
        }
        let proc_ok = match agent.strip_prefix("/agent/").filter(|p| *p != "root") {
            Some(pid) => matches!(
                self.shell.cat(&format!("/proc/{pid}/status")).await,
                Ok(b) if String::from_utf8_lossy(&b).trim() == "running"
            ),
            None => true,
        };
        proc_ok && self.shell.ls(agent).await.is_ok()
    }

    /// Answer a pending request; the owner rejects stale or terminal requests.
    pub async fn respond(&self, agent: &str, request_id: &str, bytes: &[u8]) -> Result<()> {
        ensure!(is_valid_agent_path(agent), "invalid agent path");
        ensure!(
            request_id.starts_with('r') && request_id[1..].chars().all(|c| c.is_ascii_digit()),
            "invalid request id"
        );
        let base = format!("{agent}/requests/{request_id}");
        if let Err(error) = self.write(&format!("{base}/response"), bytes).await {
            // A transport error may follow a committed answer from either device.
            let status =
                tokio::time::timeout(CONNECT_TIMEOUT, self.shell.cat(&format!("{base}/status")))
                    .await;
            let message = match status {
                Ok(Ok(bytes)) if bytes == b"pending" || bytes == b"pending\n" => {
                    "Request still pending. Review it again."
                }
                Ok(Ok(bytes)) if !bytes.is_empty() => {
                    "Request changed. This answer is unconfirmed."
                }
                _ => "Answer unconfirmed. Reconnect to check this request.",
            };
            return Err(error.context(message));
        }
        Ok(())
    }

    pub async fn control(&self, agent: &str, command: &str) -> Result<()> {
        self.write(&format!("{agent}/machine/ctl"), command.as_bytes())
            .await
    }

    pub async fn rollback(&self, agent: &str, turns: usize, tape_hash: u64) -> Result<()> {
        ensure!(
            (1..=u32::MAX as usize).contains(&turns),
            "Invalid rollback count"
        );
        // Read the checkpoint first. A later append either changes the reviewed bytes
        // or invalidates the checkpoint under the engine's exclusive writer lease.
        let root = self
            .shell
            .cat(&format!("{agent}/machine/checkpoints/current"))
            .await
            .map_err(|e| anyhow!("Cannot read current Tape checkpoint ({e:?})"))?;
        let checkpoint = std::str::from_utf8(&root)?.trim();
        ensure!(
            checkpoint
                .strip_prefix("sha256:")
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
            "Invalid Tape checkpoint"
        );
        let current = self
            .shell
            .cat(&format!("{agent}/machine/tape"))
            .await
            .map_err(|e| anyhow!("Cannot verify rollback target ({e:?})"))?;
        ensure!(
            crate::model::content_hash(&current) == tape_hash,
            "Tape changed before rollback. Review the current checkpoint."
        );

        let id = fresh_uuid_v4();
        let command = format!("rollback-if-current {checkpoint} {turns}");
        let envelope = serde_json::json!({"id": id, "command": command});
        let unknown = "Rollback unconfirmed. Check the Tape before trying again.";
        tokio::time::timeout(Duration::from_secs(3), async {
            self.write(
                &format!("{agent}/machine/ctl"),
                format!("ctl-v1 {envelope}").as_bytes(),
            )
            .await
            .context(unknown)?;
            let events = format!("{agent}/machine/ui/events");
            loop {
                let bytes = self
                    .shell
                    .cat(&events)
                    .await
                    .map_err(|_| anyhow!(unknown))?;
                for line in bytes.rsplit(|b| *b == b'\n') {
                    if let Ok(alan_agent_protocol::UiEvent::ControlResult {
                        id: result_id,
                        command: result_command,
                        ok,
                        detail,
                    }) = serde_json::from_slice(line)
                        && result_id == id
                        && result_command == command
                    {
                        ensure!(ok, "{}", detail.as_deref().unwrap_or("Rollback rejected"));
                        return Ok(());
                    }
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .context(unknown)?
    }

    async fn write(&self, path: &str, bytes: &[u8]) -> Result<()> {
        self.shell
            .write(path, bytes)
            .await
            .map_err(|e| anyhow!("write {path}: {e:?}"))
    }
}

const PROCESS_DETAIL_LIMIT: usize = 32;
const PEER_TAPE_LIMIT: u64 = 128 * 1024;

struct ProcessCoverage {
    listed: bool,
    complete: bool,
}

fn is_valid_agent_path(agent: &str) -> bool {
    agent == "/agent/root"
        || agent
            .strip_prefix("/agent/")
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

// Pin the range to the observed EOF. A concurrent append belongs to the next refresh.
fn peer_tape_range(size: u64) -> (u64, u64) {
    let count = size.min(PEER_TAPE_LIMIT);
    (size - count, count)
}

/// Bounded read-only projection for sibling tiles and cross-Agent attention.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Peer {
    pub continuity: Option<alan_agent_protocol::continuity::Observation>,
    pub path: String,
    pub activity: Activity,
    pub external_progress: Option<String>,
    pub queue: UiQueueSnapshot,
    pub delegation: Option<(&'static str, u64)>,
    pub requests_complete: bool,
    pub messages: Vec<Message>,
    pub requests: Vec<PendingRequest>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildIssue {
    Exited,
    Unavailable,
}

/// Immutable view handed to the UI thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub continuity: Option<alan_agent_protocol::continuity::Observation>,
    pub delegation: Option<(&'static str, u64)>,
    pub project_root: Option<crate::work::ProjectRoot>,
    pub dispatches: Vec<crate::work::Dispatch>,
    pub completed: Vec<crate::work::Completion>,
    pub work: Vec<crate::work::Choice>,
    pub child_issue: Option<ChildIssue>,
    /// Host-wide summaries. Use siblings() when also counting the primary snapshot.
    pub peers: Vec<Peer>,
    /// A successful Agent listing can exceed the per-process detail budget.
    pub census_listed: bool,
    pub census_complete: bool,
    pub observed: Option<std::time::Instant>,
    pub peers_observed: Option<std::time::Instant>,
    pub root_known: bool,
    pub root_agent: String,
    pub agent: String,
    pub activity: Activity,
    pub external_progress: Option<String>,
    pub queue: UiQueueSnapshot,
    pub requests_complete: bool,
    pub output_offset: u64,
    pub messages: Vec<Message>,
    pub tape_frames: Vec<TapeFrame>,
    pub tape_hash: u64,
    pub tape_inputs: Vec<String>,
    pub actions: Vec<ActionReceipt>,
    pub action_count: usize,
    pub requests: Vec<PendingRequest>,
    pub plan: Vec<PlanStep>,
    pub model_catalog: Option<std::sync::Arc<alan_agent_protocol::UiModelCatalog>>,
    pub next_model: Option<alan_agent_protocol::UiModelBinding>,
    pub active_model: Option<alan_agent_protocol::UiModelBinding>,
    pub last_generation: Option<alan_agent_protocol::UiGenerationProvenance>,
    pub system1: Option<alan_agent_protocol::UiSystem1Snapshot>,
    pub usage: Option<Usage>,
    pub budget: Option<Budget>,
    pub telemetry: TurnTelemetry,
    pub command: Option<alan_agent_protocol::CommandIsolation>,
    pub notice: Option<RuntimeNotice>,
    pub browser: Option<crate::browser::BrowserStatusDto>,
    pub(crate) history: Option<crate::session_snapshot::HistoryContinuity>,
    pub(crate) rollback_event: Option<u64>,
    pub grants: Vec<String>,
    pub grant_items: Vec<HostMountGrantItem>,
    pub processes: Vec<ProcessNode>,
    pub routes: Vec<RouteEdge>,
    pub branches: Vec<BranchInfo>,
    pub llm_summary: Vec<String>,
    pub pool_statuses: Vec<PoolLiveStatus>,
    pub llm_events: Vec<RoutingEvent>,
}

impl Snapshot {
    // A focused read never supersedes the independently sampled Host roster.
    pub(crate) fn retain_host_details(&mut self, previous: &mut Self) {
        self.peers = std::mem::take(&mut previous.peers);
        self.peers_observed = previous.peers_observed;
        if self.census_complete {
            self.peers.retain(|peer| {
                self.processes
                    .iter()
                    .any(|p| p.agent_path == peer.path && p.status != "exited")
            });
        }
    }

    pub(crate) fn siblings(&self) -> impl Iterator<Item = &Peer> {
        self.peers.iter().filter(|peer| peer.path != self.agent)
    }
}

#[cfg(test)]
mod tests;
