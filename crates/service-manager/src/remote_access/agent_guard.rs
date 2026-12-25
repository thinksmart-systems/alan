//! Lease-scoped `/agent` and `/proc` guard helpers used inline by
//! [`super::file_server::RemoteBootstrapFileServer`]:
//! 1. Track exact `submission_id`s submitted through a Remote Attachment Lease
//!    (via `/agent/<target>/io/input`, nested `children/<pid>/io/input`, and
//!    `owner-work-v1` commands on `machine/ctl`, including `ctl-v1` envelopes)
//!    and cancel ONLY those lease-owned submissions via
//!    `queue-v1 interrupt <submission_id>` on revocation or expiry.
//! 2. Reject direct writes to `/proc/<pid>/...` (including `io/input`,
//!    `io/output`, and `ctl`) outside the leased lineage fail-closed.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex as StdMutex};

use alan_agent_engine::{InputIntent, InputMode, UserInputRecord};
use alan_agentfs::{AgentActorView, AgentRootFs};
use alan_ap::{ErrorCode, Fid, FileServer, OpenMode};
use alan_kernel::Pid;

use super::types::PeerRole;

pub(crate) type SubmittedWorkKey = (Vec<String>, String);
pub(crate) type SubmittedWorkSet = Arc<StdMutex<BTreeSet<SubmittedWorkKey>>>;

pub(crate) const MAX_BUFFERED_INPUT_BYTES: usize = 4 * 1024 * 1024;
const INPUT_V1_MAGIC: &[u8] = b"alan-input-v1\n";
const MAX_LINEAGE_DEPTH: usize = 64;
const MAX_YIELD_METADATA_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrackedSurface {
    IoInput,
    MachineCtl,
    RequestResponse,
}

pub(crate) fn tracked_surface(path: &[String]) -> Option<TrackedSurface> {
    let len = path.len();
    if len >= 3 {
        match (path[len - 2].as_str(), path[len - 1].as_str()) {
            ("io", "input") => return Some(TrackedSurface::IoInput),
            ("machine", "ctl") => return Some(TrackedSurface::MachineCtl),
            _ => {}
        }
    }
    if request_response_dir(path).is_some() {
        return Some(TrackedSurface::RequestResponse);
    }
    None
}

pub(crate) fn request_response_dir(path: &[String]) -> Option<&[String]> {
    let len = path.len();
    if len < 4 {
        return None;
    }
    let dir = path[len - 3].as_str();
    let id = path[len - 2].as_str();
    let field = path[len - 1].as_str();
    if dir == "requests" && !id.is_empty() && id != "clone" && id != "events" && field == "response"
    {
        Some(&path[..len - 1])
    } else {
        None
    }
}

pub(crate) fn target_agent_prefix(path: &[String]) -> Option<Vec<String>> {
    match tracked_surface(path) {
        Some(TrackedSurface::IoInput | TrackedSurface::MachineCtl) => {
            Some(path[..path.len() - 2].to_vec())
        }
        _ => None,
    }
}

pub(crate) fn is_write_intent(mode: OpenMode) -> bool {
    matches!(
        mode,
        OpenMode::Write | OpenMode::ReadWrite | OpenMode::WriteExclusive
    )
}

pub(crate) fn normalize_walk_path(mut path: Vec<String>, names: &[String]) -> Vec<String> {
    for segment in names {
        match segment.as_str() {
            "" | "." => {}
            ".." => {
                path.pop();
            }
            other => path.push(other.to_string()),
        }
    }
    path
}

pub(crate) fn ensure_tracked_input_payload(
    raw: &[u8],
) -> Result<(Vec<u8>, Option<String>), ErrorCode> {
    if raw.is_empty() {
        return Ok((Vec::new(), None));
    }
    if let Some(json_bytes) = raw.strip_prefix(INPUT_V1_MAGIC)
        && let Ok(val) = serde_json::from_slice::<serde_json::Value>(json_bytes)
        && let Some(id) = val.get("submission_id").and_then(|v| v.as_str())
        && uuid::Uuid::parse_str(id).is_ok()
    {
        return Ok((raw.to_vec(), Some(id.to_string())));
    }
    let text = std::str::from_utf8(raw).map_err(|_| ErrorCode::BadRequest)?;
    if text.trim().is_empty() {
        return Ok((raw.to_vec(), None));
    }
    let record = UserInputRecord::new(InputIntent::Agent, InputMode::FollowUp, text.to_string());
    let submission_id = record.submission_id.clone();
    let encoded = record.encode_payload().map_err(|_| ErrorCode::Io)?;
    Ok((encoded, Some(submission_id)))
}

pub(crate) fn extract_machine_ctl_submission_id(raw: &[u8]) -> Result<Option<String>, ErrorCode> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| ErrorCode::BadRequest)?
        .trim();
    if text.is_empty() {
        return Ok(None);
    }
    let unwrapped_owned;
    let command = if let Some(json) = text.strip_prefix("ctl-v1 ") {
        let envelope: serde_json::Value =
            serde_json::from_str(json).map_err(|_| ErrorCode::BadRequest)?;
        unwrapped_owned = envelope
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        unwrapped_owned.as_str()
    } else {
        text
    };
    if let Some(json) = command.strip_prefix("owner-work-v1 ") {
        let val: serde_json::Value =
            serde_json::from_str(json).map_err(|_| ErrorCode::BadRequest)?;
        let id = val
            .get("id")
            .and_then(|v| v.as_str())
            .and_then(|raw_id| uuid::Uuid::parse_str(raw_id).ok())
            .ok_or(ErrorCode::BadRequest)?;
        return Ok(Some(id.to_string()));
    }
    Ok(None)
}

async fn is_in_leased_lineage(inner: &dyn FileServer, entry_pid: Pid, target_pid: u64) -> bool {
    let entry = entry_pid.as_u64();
    let mut cursor = target_pid;
    for _ in 0..MAX_LINEAGE_DEPTH {
        if cursor == entry {
            return true;
        }
        let fid = Fid::fresh();
        let path = vec![cursor.to_string(), "parent".to_string()];
        if inner.walk(Fid::ROOT, fid, &path).await.is_err() {
            return false;
        }
        let parent = if inner.open(fid, OpenMode::Read).await.is_ok() {
            inner
                .read(fid, 0, 64)
                .await
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
        } else {
            None
        };
        let _ = inner.clunk(fid).await;
        let Some(next) = parent else {
            return false;
        };
        if next == cursor {
            return false;
        }
        cursor = next;
    }
    false
}

/// Fail-closed check ensuring any write/mutation under `/proc/<pid>/...`
/// (including `io/input`, `io/output`, and `ctl`) targets a process inside
/// `entry_pid`'s leased lineage.
pub(crate) async fn check_proc_write_allowed(
    inner: &dyn FileServer,
    entry_pid: Pid,
    path: &[String],
) -> Result<(), ErrorCode> {
    if let Some(first) = path.first()
        && first != "self"
        && let Ok(pid) = first.parse::<u64>()
        && !is_in_leased_lineage(inner, entry_pid, pid).await
    {
        return Err(ErrorCode::NoAccess);
    }
    Ok(())
}

pub(crate) fn is_human_only_yield(raw_kind: &str, options_json: &str) -> bool {
    let kind = raw_kind.trim().to_ascii_lowercase();
    if matches!(
        kind.as_str(),
        "confirmation" | "task_budget_extension" | "host_mount" | "host_mount_grant"
    ) || kind.ends_with("_confirmation")
        || kind.ends_with("_grant")
        || kind.contains("mount")
        || kind.contains("approval")
        || kind.contains("grant")
    {
        return true;
    }
    if let Ok(payload) = serde_json::from_str::<serde_json::Value>(options_json) {
        if payload
            .get("human_only")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            return true;
        }
        if let Some(cp) = payload
            .get("checkpoint_type")
            .and_then(serde_json::Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            && (cp.contains("confirmation")
                || cp.contains("approval")
                || cp.contains("grant")
                || cp.contains("mount")
                || cp == "task_budget_extension")
        {
            return true;
        }
    }
    false
}

async fn read_bounded_agent_file(
    inner: &dyn FileServer,
    path: &[String],
) -> Result<Vec<u8>, ErrorCode> {
    let fid = Fid::fresh();
    inner.walk(Fid::ROOT, fid, path).await?;
    let res = async {
        inner.open(fid, OpenMode::Read).await?;
        let mut out = Vec::new();
        let mut offset = 0u64;
        while out.len() < MAX_YIELD_METADATA_BYTES {
            let remaining = (MAX_YIELD_METADATA_BYTES - out.len()) as u32;
            let chunk = inner.read(fid, offset, remaining).await?;
            if chunk.is_empty() {
                break;
            }
            offset = offset.saturating_add(chunk.len() as u64);
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
    .await;
    let _ = inner.clunk(fid).await;
    res
}

/// Fail-closed check ensuring writes to `requests/<id>/response` targeting a
/// human-only / approval / grant Yield require `PeerRole::can_resolve_human_only_yield()`.
pub(crate) async fn check_yield_response_write_allowed(
    inner: &dyn FileServer,
    peer_role: PeerRole,
    path: &[String],
) -> Result<(), ErrorCode> {
    let Some(req_dir) = request_response_dir(path) else {
        return Ok(());
    };
    if peer_role.can_resolve_human_only_yield() {
        return Ok(());
    }
    let mut kind_path = req_dir.to_vec();
    kind_path.push("kind".to_string());
    let kind_bytes = read_bounded_agent_file(inner, &kind_path)
        .await
        .map_err(|_| ErrorCode::NoAccess)?;
    let kind = String::from_utf8_lossy(&kind_bytes);

    let mut options_path = req_dir.to_vec();
    options_path.push("options".to_string());
    let options = match read_bounded_agent_file(inner, &options_path).await {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(ErrorCode::NotFound) => String::new(),
        Err(_) => return Err(ErrorCode::NoAccess),
    };

    if is_human_only_yield(&kind, &options) {
        return Err(ErrorCode::NoAccess);
    }
    Ok(())
}

/// Cancel ONLY the exact `submission_id`s submitted through a revoked or expired
/// remote lease, leaving unrelated local or other-peer work untouched.
pub(crate) async fn cancel_submitted_work(
    agent_root: Option<&Arc<AgentRootFs>>,
    submissions: Vec<SubmittedWorkKey>,
) {
    let Some(agent_root) = agent_root else {
        return;
    };
    if submissions.is_empty() {
        return;
    }
    let client_view = agent_root.actor_view(AgentActorView::Client);
    for (mut path, submission_id) in submissions {
        let command = format!("queue-v1 interrupt {submission_id}");
        let fid = Fid::fresh();
        path.push("machine".to_string());
        path.push("ctl".to_string());
        if client_view.walk(Fid::ROOT, fid, &path).await.is_err() {
            continue;
        }
        if client_view.open(fid, OpenMode::Write).await.is_ok() {
            let _ = client_view.write(fid, 0, command.as_bytes()).await;
        }
        let _ = client_view.clunk(fid).await;
    }
}
