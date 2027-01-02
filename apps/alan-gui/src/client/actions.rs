use super::*;
use crate::host_runner::{LaunchMode, Posture};
use crate::model::MountChip;

impl Session {
    pub(crate) async fn local_query<T: serde::de::DeserializeOwned>(
        &self,
        req: &Value,
    ) -> Result<T> {
        let req_bytes = serde_json::to_vec(req)?;
        let sock_path = socket_path(&self.runtime_dir);
        tokio::time::timeout(CONNECT_TIMEOUT, async {
            let mut stream = UnixStream::connect(&sock_path)
                .await
                .context("connect to Host socket for local request")?;
            stream.write_u32(req_bytes.len() as u32).await?;
            stream.write_all(&req_bytes).await?;
            let len = stream.read_u32().await? as usize;
            ensure!(len <= MAX_LOCAL_RESPONSE_BYTES, "Host response too large");
            let mut buf = vec![0u8; len];
            stream.read_exact(&mut buf).await?;
            serde_json::from_slice(&buf).context("decode Host response")
        })
        .await
        .context("timed out waiting for Host")?
    }
}

impl Session {
    // A GUI restart loses the launch association. Ask only about the input
    // this Process is executing. Never enumerate other desktops or guess by name.
    pub(super) async fn pending_origin(
        &self,
        agent: &str,
        queue: &UiQueueSnapshot,
        request: &crate::model::PendingRequest,
    ) -> Option<(String, PathBuf)> {
        if self.runtime_dir != crate::discovery::canonical_runtime_dir()? {
            return None;
        }
        request.review.as_ref()?;
        let id = active_input(queue)?;
        let origin = self.confirmed_project(agent, id).await?;
        if request.question.as_ref().is_some_and(|q| q.kind == "text") {
            crate::submissions::recovery::observe_question(self, agent, &request.id, id, &origin.0)
                .await;
        }
        Some(origin)
    }

    pub(crate) async fn confirmed_project(
        &self,
        agent: &str,
        id: &str,
    ) -> Option<(String, PathBuf)> {
        let req = serde_json::json!({"op":"lookup_project_start","boot_id":self.boot_id,"submission_id":id});
        let response: OpenSessionWireResponse = self.local_query(&req).await.ok()?;
        response.origin(&self.boot_id, id, agent)
    }
}

pub(crate) fn active_input(queue: &UiQueueSnapshot) -> Option<&str> {
    let [id] = queue.active_submission_ids.as_slice() else {
        return None;
    };
    (queue.known && !id.is_empty() && queue.uncertain_submission_ids.is_empty()).then_some(id)
}

impl OpenSessionWireResponse {
    fn origin(self, boot: &str, id: &str, agent: &str) -> Option<(String, PathBuf)> {
        let opened = self.confirmed(boot, id).ok()?;
        let [grant] = opened.grants.as_slice() else {
            return None;
        };
        (opened.agent_path == agent && opened.project_grant_ref.is_none())
            .then_some((opened.project_key?, grant.host_path.clone()))
    }
}

impl Peer {
    pub(crate) fn settled_reply(&self, id: &str) -> Option<&str> {
        let last = self.messages.last()?;
        let q = &self.queue;
        (self.activity == Activity::Idle
            && self.requests_complete
            && self.requests.is_empty()
            && q.known
            && !q.paused
            && !q.deferred
            && q.active_submission_ids.is_empty()
            && q.pending_submission_ids.is_empty()
            && q.uncertain_submission_ids.is_empty()
            && last.role == crate::model::Role::Assistant
            && last.submission_id.as_deref() == Some(id))
        .then_some(last.text.as_str())
    }
}

/// One Host mount grant returned by `open_session`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedSessionGrant {
    pub grant_id: String,
    pub namespace_path: String,
    pub host_path: PathBuf,
}

/// Result of opening an isolated scoped Agent Process inside the canonical host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedSession {
    pub boot_id: String,
    pub pid: u64,
    pub agent_path: String,
    pub project_key: Option<String>,
    pub project_grant_ref: Option<String>,
    pub grants: Vec<OpenedSessionGrant>,
}

#[derive(Debug, Deserialize)]
struct OpenedGrantRecordDto {
    id: String,
    namespace_path: String,
}

#[derive(Debug, Deserialize)]
struct OpenedProjectMountDto {
    grant: OpenedGrantRecordDto,
    host_path: PathBuf,
}

#[derive(Debug, Deserialize)]
struct OpenedSessionDto {
    boot_id: String,
    pid: u64,
    agent_path: String,
    project_key: Option<String>,
    project_grant_ref: Option<String>,
    #[serde(default)]
    grants: Vec<OpenedProjectMountDto>,
}

#[derive(Debug, Deserialize)]
struct OpenSessionWireResponse {
    operation_id: Option<String>,
    boot_id: Option<String>,
    session: Option<OpenedSessionDto>,
    error: Option<String>,
}

impl OpenSessionWireResponse {
    fn confirmed(self, boot: &str, submission: &str) -> Result<OpenedSessionDto> {
        ensure!(
            self.boot_id.as_deref() == Some(boot)
                && self.operation_id.as_deref() == Some(submission),
            "Unconfirmed Host response"
        );
        if let Some(error) = self.error {
            bail!("{error}")
        }
        let opened = self.session.context("Missing project receipt")?;
        ensure!(
            opened.boot_id == boot && opened.agent_path == format!("/agent/{}", opened.pid),
            "Unexpected project process"
        );
        Ok(opened)
    }
}

/// The desktop confirms exactly one new governed session, never a name lookup.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ProjectStart {
    pub boot_id: String,
    pub project_key: String,
    pub directory: PathBuf,
    pub device: u64,
    pub inode: u64,
    pub submission_id: String,
    pub goal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interrupted: Option<(alan_agent_protocol::continuity::DecisionRef, String)>,
}

impl ProjectStart {
    pub(crate) fn bound_project<'a>(
        key: &str,
        dir: &std::path::Path,
        projects: &'a [crate::cli_bridge::ProjectRecordDto],
    ) -> Option<&'a crate::cli_bridge::ProjectRecordDto> {
        let mut candidates = projects
            .iter()
            .filter(|p| p.project_key == key || p.canonical_root_path == dir);
        let p = candidates.next()?;
        (p.project_key == key
            && p.canonical_root_path == dir
            && p.grant_ref.is_none()
            && candidates.next().is_none())
        .then_some(p)
    }

    pub(crate) async fn launch(&self, host: &Session) -> Result<String> {
        ensure!(self.boot_id == host.boot_id, "Host changed");
        let mut request = serde_json::to_value(self)?;
        request["op"] = "start_project".into();
        if let Some((target, _)) = &self.interrupted {
            crate::submissions::recovery::claim(target)?;
        } else {
            crate::submissions::recovery::check_capacity()?;
        }
        let response: OpenSessionWireResponse = host.local_query(&request).await?;
        let opened = response.confirmed(&self.boot_id, &self.submission_id)?;
        ensure!(
            opened.project_key.as_ref() == Some(&self.project_key)
                && opened.project_grant_ref.is_none()
                && matches!(&opened.grants[..], [g] if g.host_path==self.directory),
            "Unexpected project receipt"
        );
        Ok(opened.agent_path)
    }
}

fn trust_posture_wire(posture: Posture) -> &'static str {
    match posture {
        Posture::Governed => "governed",
        Posture::Smart => "confined_smart",
        Posture::Trusted => "confined_trusted",
    }
}

pub(crate) fn fresh_uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    let read_ok = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes))
        .is_ok();
    if !read_ok {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = OP_SEQ.fetch_add(1, Ordering::Relaxed) as u128;
        let combined = nanos ^ (seq << 64) ^ (std::process::id() as u128);
        bytes = combined.to_le_bytes();
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

#[derive(Clone, Debug)]
pub(crate) struct ResumeSelection {
    pub grants: Vec<String>,
    pub request_id: String,
    pub boot: Option<String>,
    pub scope: String,
    pub source: String,
    pub slot: Option<String>,
}

#[derive(Debug)]
pub(crate) struct ResumeRejected(String);
impl std::fmt::Display for ResumeRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl ResumeSelection {
    pub(crate) fn saved_mounts(&self) -> Result<Vec<MountChip>> {
        if self.grants.is_empty() {
            return Ok(Vec::new());
        }
        let saved = crate::cli_bridge::list_host_grants_sync()?;
        self.grants
            .iter()
            .map(|id| {
                let g = saved
                    .iter()
                    .find(|g| g.id == *id)
                    .context("Saved mount unavailable. Review project access.")?;
                Ok(MountChip::new(g.canonical_path.clone(), g.is_read_write())
                    .with_grant(id.clone(), g.namespace_path.clone()))
            })
            .collect()
    }
}

/// Request a new isolated Agent Process inside an already-running canonical host.
pub fn open_session_sync(
    candidate: &Candidate,
    project_dir: &Path,
    mode: LaunchMode,
    posture: Posture,
    extra_mounts: &[MountChip],
) -> Result<OpenedSession> {
    launch_session_sync(candidate, project_dir, mode, posture, extra_mounts, None)
}

pub(crate) fn launch_session_sync(
    candidate: &Candidate,
    project_dir: &Path,
    mode: LaunchMode,
    posture: Posture,
    extra_mounts: &[MountChip],
    resume: Option<&ResumeSelection>,
) -> Result<OpenedSession> {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream as StdUnixStream;

    let mut host_mounts = vec![serde_json::json!({
        "host_path": project_dir,
        "access": "read_write",
    })];
    for chip in extra_mounts {
        if !crate::state::same_dir(&chip.path, project_dir) {
            let mut spec = serde_json::json!({
                "host_path": chip.path,
                "access": if chip.read_write { "read_write" } else { "read_only" },
            });
            if let Some(grant_id) = chip.grant_id.as_deref() {
                spec["saved_grant_id"] = serde_json::json!(grant_id);
            }
            host_mounts.push(spec);
        }
    }
    // Leave `cwd` unset so `open_session` starts at the valid Process namespace
    // root (`/`) before installing `host_mounts`; host filesystem paths are not
    // valid Process namespace working directories.
    let mut req = serde_json::json!({
        "op": "open_session",
        "trust_posture": trust_posture_wire(posture),
        "ephemeral_rollout": mode == LaunchMode::Ephemeral,
        "host_mounts": host_mounts,
    });
    if let Some(selection) = resume {
        ensure!(
            mode != LaunchMode::Ephemeral
                && selection
                    .boot
                    .as_ref()
                    .is_none_or(|id| id == &candidate.status.boot_id),
            "Host or project changed. Refresh history."
        );
        req["op"] = "resume_session".into();
        req["boot_id"] = candidate.status.boot_id.clone().into();
        req["source_rollout_id"] = selection.source.clone().into();
        req["project_fingerprint"] = selection.scope.clone().into();
        req["request_id"] = selection.request_id.clone().into();
    }
    let send = |req: &Value| -> Result<OpenSessionWireResponse> {
        let req_bytes = serde_json::to_vec(req)?;
        let sock_path = candidate.socket_path();
        let mut stream = StdUnixStream::connect(&sock_path)
            .with_context(|| format!("connect to canonical host socket {}", sock_path.display()))?;
        stream.set_read_timeout(Some(CONNECT_TIMEOUT))?;
        stream.set_write_timeout(Some(CONNECT_TIMEOUT))?;
        stream.write_all(&(req_bytes.len() as u32).to_be_bytes())?;
        stream.write_all(&req_bytes)?;
        stream.flush()?;

        let mut len_buf = [0u8; 4];
        stream.read_exact(&mut len_buf)?;
        let len = u32::from_be_bytes(len_buf) as usize;
        ensure!(
            len <= MAX_LOCAL_RESPONSE_BYTES,
            "open_session response too large"
        );
        let mut buf = vec![0u8; len];
        stream.read_exact(&mut buf)?;
        serde_json::from_slice(&buf).context("decode session response")
    };
    let resp = match send(&req) {
        Err(_) if resume.is_some() => {
            req["op"] = "lookup_resume".into();
            send(&req).context(
                "Continuation unconfirmed. Refresh the running Agents before trying again.",
            )?
        }
        response => response?,
    };
    if let Some(err) = resp.error {
        if req["op"] == "resume_session"
            && resp.session.is_none()
            && resp.boot_id.as_ref() == Some(&candidate.status.boot_id)
        {
            return Err(anyhow::Error::msg(ResumeRejected(err)));
        }
        bail!("{err}");
    }
    let resp_boot_id = resp.boot_id.context("open_session missing boot_id")?;
    ensure!(
        resp_boot_id == candidate.status.boot_id,
        "open_session response belongs to another boot"
    );
    let session = resp.session.context("open_session missing session")?;
    ensure!(
        session.boot_id == candidate.status.boot_id,
        "open_session session belongs to another boot"
    );
    let agent_path = if session.agent_path.is_empty() {
        format!("/agent/{}", session.pid)
    } else {
        session.agent_path
    };
    if let Some(selection) = resume {
        ensure!(
            agent_path == format!("/agent/{}", session.pid),
            "Unconfirmed Agent identity"
        );
        std::thread::scope(|scope| {
            scope
                .spawn(|| -> Result<()> {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?
                        .block_on(async {
                            let attached = attach(candidate).await?;
                            let bytes = tokio::time::timeout(
                                CONNECT_TIMEOUT,
                                attached
                                    .shell
                                    .cat(&format!("{agent_path}/machine/ui/recovery")),
                            )
                            .await??;
                            let receipt: crate::session_snapshot::SessionReceipt =
                                serde_json::from_slice(&bytes)?;
                            ensure!(
                                receipt.matches(&session.boot_id, &agent_path)
                                    && receipt.active_project_fingerprint == selection.scope
                                    && receipt.source_rollout_id.as_ref()
                                        == Some(&selection.source)
                                    && receipt.current_rollout_id != selection.source,
                                "Mismatched continuation receipt"
                            );
                            Ok::<_, anyhow::Error>(())
                        })
                })
                .join()
                .map_err(|_| anyhow!("receipt reader stopped"))?
        })
        .context("Continuation unconfirmed. Refresh running Agents before trying again.")?;
    }
    let grants = session
        .grants
        .into_iter()
        .map(|entry| OpenedSessionGrant {
            grant_id: entry.grant.id,
            namespace_path: entry.grant.namespace_path,
            host_path: entry.host_path,
        })
        .collect();
    Ok(OpenedSession {
        boot_id: session.boot_id,
        pid: session.pid,
        agent_path,
        project_key: session.project_key,
        project_grant_ref: session.project_grant_ref,
        grants,
    })
}

/// Close and release a scoped Agent Process opened via [`open_session_sync`].
pub fn close_session_sync(candidate: &Candidate, pid: u64) -> Result<()> {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream as StdUnixStream;

    let req = serde_json::json!({
        "op": "close_session",
        "pid": pid,
    });
    let req_bytes = serde_json::to_vec(&req)?;
    let sock_path = candidate.socket_path();
    let mut stream = StdUnixStream::connect(&sock_path)
        .with_context(|| format!("connect to canonical host socket {}", sock_path.display()))?;
    stream.set_read_timeout(Some(CONNECT_TIMEOUT))?;
    stream.set_write_timeout(Some(CONNECT_TIMEOUT))?;
    stream.write_all(&(req_bytes.len() as u32).to_be_bytes())?;
    stream.write_all(&req_bytes)?;
    stream.flush()?;

    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf)?;
    let len = u32::from_be_bytes(len_buf) as usize;
    ensure!(
        len <= MAX_LOCAL_RESPONSE_BYTES,
        "close_session response too large"
    );
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf)?;
    let resp: OpenSessionWireResponse =
        serde_json::from_slice(&buf).context("decode close_session response")?;
    if let Some(err) = resp.error {
        bail!("{err}");
    }
    let resp_boot_id = resp.boot_id.context("close_session missing boot_id")?;
    ensure!(
        resp_boot_id == candidate.status.boot_id,
        "close_session response belongs to another boot"
    );
    Ok(())
}

impl Session {
    pub(super) async fn actions(
        &self,
        agent: &str,
        completed: &mut Vec<crate::work::Completion>,
        messages: &mut [Message],
    ) -> (Vec<ActionReceipt>, usize) {
        let mut outputs = Vec::new();
        let candidates = std::mem::take(completed);
        let mut ids = self
            .numbered(&format!("{agent}/actions"), 'a')
            .await
            .unwrap_or_default();
        let total = ids.len();
        ids.drain(..total.saturating_sub(LIVE_RECEIPTS));
        let mut out = Vec::with_capacity(ids.len());
        for (id, _) in ids {
            let base = format!("{agent}/actions/{id}");
            let sh = &self.shell;
            let status = lossy(sh.cat(&format!("{base}/status")).await);
            if status.is_empty() {
                continue;
            }
            let result = lossy(sh.cat(&format!("{base}/result")).await);
            if status.trim() == "completed"
                && let Some(item) = candidates
                    .iter()
                    .find(|c| c.action_id == id && c.matches_action(&result))
            {
                completed.push(item.clone());
            }
            if matches!(status.trim(), "completed" | "failed" | "cancelled")
                && messages
                    .iter()
                    .any(|m| m.role == crate::model::Role::Command && m.submission_id.is_some())
                && let Ok(value) = serde_json::from_str::<Value>(&result)
                && let Some(call) = value["call_id"].as_str()
                && let Some(index) = messages.iter().position(|m| {
                    m.role == crate::model::Role::Command
                        && m.submission_id.as_deref() == Some(call)
                })
                && let Some(code) = value["exit_code"]
                    .as_i64()
                    .and_then(|n| i32::try_from(n).ok())
            {
                outputs.push((index, id.clone(), code));
            }
            let mut receipt = ActionReceipt::from_files(
                &id,
                &lossy(sh.cat(&format!("{base}/name")).await),
                &status,
                &result,
            );
            if receipt.accepts_program()
                && let Ok(bytes) = self
                    .preview_bytes(
                        &format!("{base}/output"),
                        (2 * crate::method::program::LIMIT + 1) as u64,
                        std::time::Duration::from_secs(2),
                    )
                    .await
            {
                if let Some(e) = receipt.checked_output(&result, &bytes) {
                    receipt.evaluation = Some(e.in_scope(agent));
                } else if let Some(e) = receipt.observed_output(&result, &bytes) {
                    receipt.observed_evaluation = Some(e.in_scope(agent));
                }
            }
            // A dispatch title only contains role, PID and state. Read the
            // answer after final publication, never the initial launch note.
            if receipt.child_run.is_some()
                && receipt.succeeded()
                && serde_json::from_str::<Value>(&result)
                    .is_ok_and(|v| v["child_state"] == "completed")
                && let Ok(bytes) = self
                    .preview_bytes(&format!("{base}/output"), 512, Duration::from_millis(250))
                    .await
                && let Some(line) = String::from_utf8_lossy(&bytes)
                    .lines()
                    .map(str::trim)
                    .find(|s| !s.is_empty())
            {
                receipt.child_reply = Some(crate::state::preview(line, 100));
            }
            out.push(receipt);
        }
        // A command's submission ID is its call ID. Never infer a pairing from
        // command text, action order or the current PID.
        for (index, id, code) in &outputs {
            if outputs.iter().filter(|(i, _, _)| i == index).count() != 1 {
                continue;
            }
            if let Ok(file) = self
                .read_preview(&format!("{agent}/actions/{id}/output"))
                .await
                && !file.truncated
                && let Ok(streams) = serde_json::from_str::<Value>(&file.content)
            {
                let stdout = streams["stdout"].as_str().unwrap_or_default();
                let stderr = streams["stderr"]
                    .as_str()
                    .or_else(|| streams["error"].as_str())
                    .unwrap_or_default();
                let join = if stdout.is_empty() || stdout.ends_with('\n') || stderr.is_empty() {
                    ""
                } else {
                    "\n"
                };
                messages[*index].output =
                    Some((id.clone(), *code, format!("{stdout}{join}{stderr}")));
            }
        }
        (out, total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_ap::{Fid, FileServer, reference::MemFs};

    #[test]
    fn only_an_unambiguous_live_input_and_its_own_receipt_identify_a_project() {
        let mut q = UiQueueSnapshot {
            active_submission_ids: vec!["a".into()],
            ..Default::default()
        };
        assert_eq!(active_input(&q), None);
        q.known = true;
        assert_eq!(active_input(&q), Some("a"));
        q.uncertain_submission_ids.push("other".into());
        assert_eq!(active_input(&q), None);
        q.uncertain_submission_ids.clear();
        q.active_submission_ids.push("other".into());
        assert_eq!(active_input(&q), None);
        q.active_submission_ids = vec![String::new()];
        assert_eq!(active_input(&q), None);
        let mut receipt = serde_json::json!({"boot_id":"b","operation_id":"a", "session":{
            "boot_id":"b","pid":9,"agent_path":"/agent/9","project_key":"p",
            "grants":[{"host_path":"/work","grant":{"id":"g","namespace_path":"/mnt/g"}}]}});
        let decode =
            |v: &Value| serde_json::from_value::<OpenSessionWireResponse>(v.clone()).unwrap();
        let lookup = |v: &Value| decode(v).origin("b", "a", "/agent/9");
        assert_eq!(lookup(&receipt), Some(("p".into(), PathBuf::from("/work"))));
        assert_eq!(decode(&receipt).origin("b", "a", "/agent/10"), None);
        for path in [
            "/boot_id",
            "/operation_id",
            "/session/boot_id",
            "/session/agent_path",
        ] {
            let mut wrong = receipt.clone();
            *wrong.pointer_mut(path).unwrap() = "other".into();
            assert_eq!(lookup(&wrong), None);
        }
        receipt["session"]["pid"] = 10.into();
        assert_eq!(lookup(&receipt), None);
        receipt["session"]["pid"] = 9.into();
        receipt["session"]["project_grant_ref"] = "changed".into();
        assert_eq!(lookup(&receipt), None);
    }

    #[test]
    fn launch_and_reconnection_require_one_matching_current_binding() {
        use crate::cli_bridge::ProjectRecordDto;
        let p: ProjectRecordDto = serde_json::from_value(
            serde_json::json!({"project_key":"alpha","canonical_root_path":"/alpha"}),
        )
        .unwrap();
        let mut alias = p.clone();
        alias.canonical_root_path = "/other".into();
        let mut other = p.clone();
        other.project_key = "other".into();
        let mut saved = p.clone();
        saved.grant_ref = Some("g".into());
        let check = |list: &[ProjectRecordDto]| {
            ProjectStart::bound_project("alpha", std::path::Path::new("/alpha"), list).cloned()
        };
        assert_eq!(check(std::slice::from_ref(&p)), Some(p.clone()));
        for list in [
            vec![],
            vec![saved],
            vec![alias.clone()],
            vec![other.clone()],
            vec![p.clone(), alias],
            vec![p, other],
        ] {
            assert!(check(&list).is_none())
        }
    }

    async fn fixture() -> Session {
        let fs = Arc::new(MemFs::writable());
        let entries = [
            (Fid::ROOT, Fid::new(201), "agent", FileKind::Dir),
            (Fid::new(201), Fid::new(202), "actions", FileKind::Dir),
            (Fid::new(202), Fid::new(203), "a1", FileKind::Dir),
            (Fid::new(203), Fid::new(204), "name", FileKind::File),
            (Fid::new(203), Fid::new(205), "status", FileKind::File),
            (Fid::new(203), Fid::new(206), "result", FileKind::File),
            (Fid::new(203), Fid::new(207), "output", FileKind::File),
        ];
        for (parent, fid, name, kind) in entries {
            fs.create(parent, fid, name, kind).await.unwrap();
        }
        for (_, fid, _, _) in entries {
            fs.clunk(fid).await.unwrap();
        }
        Session {
            shell: Shell::new(InProcessTransport::new(fs)),
            boot_id: "test".into(),
            runtime_dir: PathBuf::new(),
        }
    }

    #[tokio::test]
    async fn checked_output_comes_from_action_bytes_even_when_preview_is_cut_off() {
        let session = fixture().await;
        let p:crate::method::program::Program=serde_json::from_value(serde_json::json!({
            "run":"size","definitions":{"size":{"input":"text","output":"int","body":{"typescript":"(s:string)=>s.length"}}},
            "examples":[{"input":"ab","want":2,"run":"size"}]
        })).unwrap();
        let payload = serde_json::json!({"proposal":p,"revision":p.revision().unwrap(),"result":3});
        let meta = serde_json::json!({"exit_code":0,"call_id":"tool","submission_id":"sent","preview_truncated":true,"result_preview":"not the source"});
        for (file, value) in [
            ("name", "check_command".into()),
            ("status", "completed".into()),
            ("result", meta.to_string()),
            ("output", payload.to_string()),
        ] {
            session
                .shell
                .write(&format!("/agent/actions/a1/{file}"), value.as_bytes())
                .await
                .unwrap();
        }
        let rows = session.actions("/agent", &mut Vec::new(), &mut []).await.0;
        let checked = rows[0].evaluation.as_ref().unwrap();
        assert_eq!(checked.action, "a1");
        assert_eq!(checked.submission, "sent");
        assert_eq!(checked.source, serde_json::to_string(&p).unwrap());
        assert!(checked.effect_class.allows_pure_replay() && rows[0].observed_evaluation.is_none());
        assert!(rows[0].provenance().resolved().is_some());
    }

    #[tokio::test]
    async fn actions_project_observed_codemode_and_reject_prose_or_truncated_output() {
        let s = fixture().await;
        let meta = r#"{"exit_code":0,"call_id":"c","submission_id":"s","preview_truncated":true,"result_preview":"prose","taint_provenance":{"kind":"third_party_mcp","source":"mcp_docs_search"}}"#;
        let obs = r#"{"success":true,"truncated":false,"value":1,"proposals":[{"kind":"edit_file"}],"dispatched":false,"stats":{"elapsed_ms":4,"ap_calls":2,"bytes_read":256,"decisions_used":1}}"#;
        for (f, v) in [
            ("name", "codemode"),
            ("status", "completed"),
            ("result", meta),
            ("output", obs),
        ] {
            s.shell
                .write(&format!("/agent/actions/a1/{f}"), v.as_bytes())
                .await
                .unwrap();
        }
        let row = &s.actions("/agent", &mut Vec::new(), &mut []).await.0[0];
        let prov = row.provenance();
        let fx = &prov.resolved().unwrap().effect_class;
        assert!(row.evaluation.is_none() && row.observed_evaluation.is_some());
        assert!(!fx.allows_pure_replay() && fx.has_third_party_mcp_taint());
        let bads = [
            "Done: 2 hits.",
            r#"{"success":true,"truncated":true,"value":1,"stats":{"ap_calls":1}}"#,
        ];
        for bad in bads {
            s.shell
                .write("/agent/actions/a1/output", bad.as_bytes())
                .await
                .unwrap();
            let r = &s.actions("/agent", &mut Vec::new(), &mut []).await.0[0];
            assert!(r.evaluation.is_none() && r.observed_evaluation.is_none());
            assert!(r.provenance().resolved().is_none());
        }
    }

    #[tokio::test]
    async fn child_reply_uses_only_terminal_output_and_bounds_long_lines() {
        let session = fixture().await;
        for (file, value) in [("name", "subagent:review"), ("status", "completed")] {
            session
                .shell
                .write(&format!("/agent/actions/a1/{file}"), value.as_bytes())
                .await
                .unwrap();
        }
        for (state, output, expected) in [
            ("running", "launched".to_owned(), None),
            (
                "completed",
                "\n第一行\n第二行".into(),
                Some("第一行".to_owned()),
            ),
            (
                "completed",
                "é".repeat(3000),
                Some(format!("{}…", "é".repeat(99))),
            ),
        ] {
            let result = serde_json::json!({"child_state":state,"background":true,"child_run_id":"abc","child_pid":"9"});
            session
                .shell
                .write("/agent/actions/a1/result", result.to_string().as_bytes())
                .await
                .unwrap();
            session
                .shell
                .write("/agent/actions/a1/output", output.as_bytes())
                .await
                .unwrap();
            let rows = session.actions("/agent", &mut Vec::new(), &mut []).await.0;
            assert_eq!(rows[0].child_reply, expected);
        }
    }

    #[tokio::test]
    async fn command_results_use_the_submission_id_even_for_identical_commands() {
        let session = fixture().await;
        for (file, value) in [
            ("name", "bash"),
            ("status", "failed"),
            ("result", r#"{"call_id":"second","exit_code":2}"#),
            ("output", r#"{"stdout":"before","stderr":"failed"}"#),
        ] {
            session
                .shell
                .write(&format!("/agent/actions/a1/{file}"), value.as_bytes())
                .await
                .unwrap();
        }
        let mut messages = parse_tape(br#"{"kind":"message","role":"user","input_intent":"command","content":"test","submission_id":"first"}
{"kind":"message","role":"user","input_intent":"command","content":"test","submission_id":"second"}"#, 10);
        session
            .actions("/agent", &mut Vec::new(), &mut messages)
            .await;
        assert_eq!(messages[0].output, None);
        assert_eq!(
            messages[1].output,
            Some(("a1".into(), 2, "before\nfailed".into()))
        );
    }
}
