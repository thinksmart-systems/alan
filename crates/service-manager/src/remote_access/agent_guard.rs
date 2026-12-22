//! Lease-scoped `/agent` view that tracks exact `submission_id`s submitted
//! through a Remote Attachment Lease and cancels ONLY those lease-owned
//! submissions via `queue-v1 interrupt <submission_id>` on revocation or expiry.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex as StdMutex};

use alan_agent_engine::{InputIntent, InputMode, UserInputRecord};
use alan_agentfs::{AgentActorView, AgentRootFs, AgentRootView};
use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use async_trait::async_trait;
use tokio::sync::watch;

pub(crate) type SubmittedWorkKey = (Vec<String>, String);
pub(crate) type SubmittedWorkSet = Arc<StdMutex<BTreeSet<SubmittedWorkKey>>>;

const INPUT_V1_MAGIC: &[u8] = b"alan-input-v1\n";
const MAX_BUFFERED_INPUT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
struct FidMeta {
    path: Vec<String>,
    input_write_buf: Option<Vec<u8>>,
}

impl FidMeta {
    fn is_agent_io_input(&self) -> bool {
        let len = self.path.len();
        len >= 3 && self.path[len - 2] == "io" && self.path[len - 1] == "input"
    }

    fn target_agent_prefix(&self) -> Option<Vec<String>> {
        if self.is_agent_io_input() {
            Some(self.path[..self.path.len() - 2].to_vec())
        } else {
            None
        }
    }
}

/// Wraps an [`AgentRootView`] for one Remote Attachment Lease so writes to any
/// `/agent/<target>/io/input` (including nested `children/<pid>/io/input` paths)
/// record their exact UUID `submission_id`, and all operations fail closed once
/// the lease is revoked or expired.
pub(crate) struct LeaseTrackedAgentView {
    inner: Arc<AgentRootView>,
    submitted_work: SubmittedWorkSet,
    revoked: watch::Receiver<bool>,
    fids: StdMutex<HashMap<Fid, FidMeta>>,
}

impl LeaseTrackedAgentView {
    pub(crate) fn new(
        agent_root: &Arc<AgentRootFs>,
        submitted_work: SubmittedWorkSet,
        revoked: watch::Receiver<bool>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: agent_root.actor_view(AgentActorView::Client),
            submitted_work,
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

fn ensure_tracked_input_payload(raw: &[u8]) -> Result<(Vec<u8>, Option<String>), ErrorCode> {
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

#[async_trait]
impl FileServer for LeaseTrackedAgentView {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        let qid = self.inner.walk(fid, newfid, names).await?;
        let mut path = self.path_of(fid);
        for segment in names {
            match segment.as_str() {
                "" | "." => {}
                ".." => {
                    path.pop();
                }
                other => path.push(other.to_string()),
            }
        }
        self.fids.lock().unwrap_or_else(|p| p.into_inner()).insert(
            newfid,
            FidMeta {
                path,
                input_write_buf: None,
            },
        );
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        let qid = self.inner.open(fid, mode).await?;
        if matches!(
            mode,
            OpenMode::Write | OpenMode::ReadWrite | OpenMode::WriteExclusive
        ) {
            let mut fids = self.fids.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(meta) = fids.get_mut(&fid)
                && meta.is_agent_io_input()
            {
                meta.input_write_buf = Some(Vec::new());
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
        let is_buffered_input = {
            let mut fids = self.fids.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(meta) = fids.get_mut(&fid)
                && let Some(buf) = meta.input_write_buf.as_mut()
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
        if is_buffered_input {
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
                input_write_buf: None,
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
            && let Some(ref buf) = meta.input_write_buf
            && !buf.is_empty()
        {
            if self.is_revoked() {
                let _ = self.inner.clunk(fid).await;
                return Err(ErrorCode::NoAccess);
            }
            let (payload, submission_id) = ensure_tracked_input_payload(buf)?;
            if let (Some(target_prefix), Some(id)) = (meta.target_agent_prefix(), submission_id) {
                self.submitted_work
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert((target_prefix, id));
            }
            self.inner.write(fid, 0, &payload).await?;
        }
        self.inner.clunk(fid).await
    }
}

/// Cancel ONLY the exact `submission_id`s submitted through a revoked or expired
/// remote lease, leaving unrelated local or other-peer work untouched.
pub(crate) async fn cancel_submitted_work(
    agent_root: Option<&Arc<AgentRootFs>>,
    submissions: Vec<(Vec<String>, String)>,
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
