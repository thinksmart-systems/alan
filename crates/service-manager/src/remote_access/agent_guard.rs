//! Lease-scoped `/agent` and `/proc` guards that:
//! 1. Track exact `submission_id`s submitted through a Remote Attachment Lease
//!    (via `/agent/<target>/io/input`, nested `children/<pid>/io/input`, and
//!    `owner-work-v1` commands on `machine/ctl`, including `ctl-v1` envelopes)
//!    and cancel ONLY those lease-owned submissions via
//!    `queue-v1 interrupt <submission_id>` on revocation or expiry.
//! 2. Prevent bypassing `/agent` submission tracking via direct writes to
//!    `/proc/<pid>/io/input` or `/proc/<pid>/ctl` outside the leased lineage.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex as StdMutex};

use alan_agent_engine::{InputIntent, InputMode, UserInputRecord};
use alan_agentfs::{AgentActorView, AgentRootFs, AgentRootView};
use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use alan_kernel::Pid;
use async_trait::async_trait;
use tokio::sync::watch;

pub(crate) type SubmittedWorkKey = (Vec<String>, String);
pub(crate) type SubmittedWorkSet = Arc<StdMutex<BTreeSet<SubmittedWorkKey>>>;

const INPUT_V1_MAGIC: &[u8] = b"alan-input-v1\n";
const MAX_BUFFERED_INPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_LINEAGE_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrackedSurface {
    IoInput,
    MachineCtl,
}

#[derive(Clone, Debug)]
struct FidMeta {
    path: Vec<String>,
    tracked_buf: Option<(TrackedSurface, Vec<u8>)>,
}

impl FidMeta {
    fn tracked_surface(&self) -> Option<TrackedSurface> {
        let len = self.path.len();
        if len < 3 {
            return None;
        }
        match (self.path[len - 2].as_str(), self.path[len - 1].as_str()) {
            ("io", "input") => Some(TrackedSurface::IoInput),
            ("machine", "ctl") => Some(TrackedSurface::MachineCtl),
            _ => None,
        }
    }

    fn target_agent_prefix(&self) -> Option<Vec<String>> {
        self.tracked_surface()
            .map(|_| self.path[..self.path.len() - 2].to_vec())
    }
}

fn is_write_intent(mode: OpenMode) -> bool {
    matches!(
        mode,
        OpenMode::Write | OpenMode::ReadWrite | OpenMode::WriteExclusive
    )
}

fn normalize_walk_path(mut path: Vec<String>, names: &[String]) -> Vec<String> {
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

fn ensure_tracked_input_payload(raw: &[u8]) -> Result<(Vec<u8>, Option<String>), ErrorCode> {
    if raw.is_empty() {
        return Ok((Vec::new(), None));
    }
    if let Some(json_bytes) = raw.strip_prefix(INPUT_V1_MAGIC)
        && let Ok(val) = serde_json::from_slice::<serde_json::Value>(json_bytes)
        && let Some(id) = val.get("submission_id").and_then(|v| v.as_str())
        && let Ok(parsed) = uuid::Uuid::parse_str(id)
    {
        return Ok((raw.to_vec(), Some(parsed.to_string())));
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

fn extract_machine_ctl_submission_id(raw: &[u8]) -> Result<Option<String>, ErrorCode> {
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

/// Wraps an [`AgentRootView`] for one Remote Attachment Lease so writes to any
/// `/agent/<target>/io/input` or work-producing `machine/ctl` command record
/// their exact UUID `submission_id`, and all operations fail closed once the
/// lease is revoked or expired.
pub(crate) struct LeaseTrackedAgentView {
    inner: Arc<AgentRootView>,
    submitted_work: SubmittedWorkSet,
    commit_gate: Arc<tokio::sync::Mutex<()>>,
    revoked: watch::Receiver<bool>,
    fids: StdMutex<HashMap<Fid, FidMeta>>,
}

impl LeaseTrackedAgentView {
    pub(crate) fn new(
        agent_root: &Arc<AgentRootFs>,
        submitted_work: SubmittedWorkSet,
        commit_gate: Arc<tokio::sync::Mutex<()>>,
        revoked: watch::Receiver<bool>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: agent_root.actor_view(AgentActorView::Client),
            submitted_work,
            commit_gate,
            revoked,
            fids: StdMutex::new(HashMap::new()),
        })
    }

    fn is_revoked(&self) -> bool {
        *self.revoked.borrow()
    }

    fn path_of(&self, fid: Fid) -> Vec<String> {
        if fid == Fid::ROOT {
            return Vec::new();
        }
        self.fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&fid)
            .map(|meta| meta.path.clone())
            .unwrap_or_default()
    }
}

#[async_trait]
impl FileServer for LeaseTrackedAgentView {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        let qid = self.inner.walk(fid, newfid, names).await?;
        let path = normalize_walk_path(self.path_of(fid), names);
        self.fids.lock().unwrap_or_else(|p| p.into_inner()).insert(
            newfid,
            FidMeta {
                path,
                tracked_buf: None,
            },
        );
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        let qid = self.inner.open(fid, mode).await?;
        if is_write_intent(mode) {
            let mut fids = self.fids.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(meta) = fids.get_mut(&fid)
                && let Some(surface) = meta.tracked_surface()
            {
                meta.tracked_buf = Some((surface, Vec::new()));
            }
        }
        Ok(qid)
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        self.inner.read(fid, offset, count).await
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        let is_buffered = {
            let mut fids = self.fids.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(meta) = fids.get_mut(&fid)
                && let Some((_, buf)) = meta.tracked_buf.as_mut()
            {
                let start = usize::try_from(offset).map_err(|_| ErrorCode::BadRequest)?;
                let end = start.checked_add(data.len()).ok_or(ErrorCode::BadRequest)?;
                if end > MAX_BUFFERED_INPUT_BYTES {
                    return Err(ErrorCode::BadRequest);
                }
                if end > buf.len() {
                    buf.resize(end, 0);
                }
                buf[start..end].copy_from_slice(data);
                true
            } else {
                false
            }
        };
        if is_buffered {
            return Ok(data.len() as u32);
        }
        self.inner.write(fid, offset, data).await
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        self.inner.stat(fid).await
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        let qid = self.inner.create(fid, newfid, name, kind).await?;
        let mut path = self.path_of(fid);
        path.push(name.to_string());
        self.fids.lock().unwrap_or_else(|p| p.into_inner()).insert(
            newfid,
            FidMeta {
                path,
                tracked_buf: None,
            },
        );
        Ok(qid)
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        self.inner.remove(fid).await
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        let meta = self
            .fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&fid);
        if let Some(meta) = meta
            && let Some((surface, ref buf)) = meta.tracked_buf
            && !buf.is_empty()
        {
            let _commit_guard = self.commit_gate.lock().await;
            if self.is_revoked() {
                let _ = self.inner.clunk(fid).await;
                return Err(ErrorCode::NoAccess);
            }
            let (payload, submission_id) = match surface {
                TrackedSurface::IoInput => ensure_tracked_input_payload(buf)?,
                TrackedSurface::MachineCtl => {
                    let id = extract_machine_ctl_submission_id(buf)?;
                    (buf.clone(), id)
                }
            };
            if let (Some(target_prefix), Some(id)) = (meta.target_agent_prefix(), submission_id) {
                self.submitted_work
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert((target_prefix, id));
            }
            self.inner.write(fid, 0, &payload).await?;
            return self.inner.clunk(fid).await;
        }
        self.inner.clunk(fid).await
    }
}

/// Wraps a Remote Entry Process's `/proc` mount so direct writes to
/// `/proc/<pid>/io/input` or `/proc/<pid>/ctl` outside the leased lineage are
/// rejected fail-closed (preventing bypass of [`LeaseTrackedAgentView`]).
pub(crate) struct LeaseScopedProcFs {
    inner: Arc<dyn FileServer>,
    entry_pid: Pid,
    revoked: watch::Receiver<bool>,
    fids: StdMutex<HashMap<Fid, Vec<String>>>,
}

impl LeaseScopedProcFs {
    pub(crate) fn new(
        inner: Arc<dyn FileServer>,
        entry_pid: Pid,
        revoked: watch::Receiver<bool>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner,
            entry_pid,
            revoked,
            fids: StdMutex::new(HashMap::new()),
        })
    }

    fn is_revoked(&self) -> bool {
        *self.revoked.borrow()
    }

    fn path_of(&self, fid: Fid) -> Vec<String> {
        if fid == Fid::ROOT {
            return Vec::new();
        }
        self.fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&fid)
            .cloned()
            .unwrap_or_default()
    }

    async fn is_in_leased_lineage(&self, target_pid: u64) -> bool {
        let entry = self.entry_pid.as_u64();
        let mut cursor = target_pid;
        for _ in 0..MAX_LINEAGE_DEPTH {
            if cursor == entry {
                return true;
            }
            let fid = Fid::fresh();
            let path = vec![cursor.to_string(), "parent".to_string()];
            if self.inner.walk(Fid::ROOT, fid, &path).await.is_err() {
                return false;
            }
            let parent = if self.inner.open(fid, OpenMode::Read).await.is_ok() {
                self.inner
                    .read(fid, 0, 64)
                    .await
                    .ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .and_then(|s| s.trim().parse::<u64>().ok())
            } else {
                None
            };
            let _ = self.inner.clunk(fid).await;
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

    async fn check_write_allowed(&self, fid: Fid) -> Result<(), ErrorCode> {
        let path = self.path_of(fid);
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let target_pid = match refs.as_slice() {
            [pid_str, "io", "input"] | [pid_str, "ctl"] if *pid_str != "self" => {
                pid_str.parse::<u64>().ok()
            }
            _ => None,
        };
        if let Some(pid) = target_pid
            && !self.is_in_leased_lineage(pid).await
        {
            return Err(ErrorCode::NoAccess);
        }
        Ok(())
    }
}

#[async_trait]
impl FileServer for LeaseScopedProcFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        let qid = self.inner.walk(fid, newfid, names).await?;
        let path = normalize_walk_path(self.path_of(fid), names);
        self.fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(newfid, path);
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        if is_write_intent(mode) {
            self.check_write_allowed(fid).await?;
        }
        self.inner.open(fid, mode).await
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        self.inner.read(fid, offset, count).await
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        self.check_write_allowed(fid).await?;
        self.inner.write(fid, offset, data).await
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        self.inner.stat(fid).await
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        let qid = self.inner.create(fid, newfid, name, kind).await?;
        let mut path = self.path_of(fid);
        path.push(name.to_string());
        self.fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(newfid, path);
        Ok(qid)
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        self.inner.remove(fid).await
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&fid);
        self.inner.clunk(fid).await
    }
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
