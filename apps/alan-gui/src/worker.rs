//! Worker ↔ UI bridge.
//!
//! A dedicated thread owns a Tokio runtime and every aP session. The UI sends
//! [`Intent`]s and receives [`Update`]s; owner events are only invalidation
//! hints that trigger bounded re-reads, so a missed hint costs latency, never
//! correctness. Dropping the bridge (closing the App) detaches every session
//! without touching the instances themselves.

use std::collections::HashMap;
use std::time::Duration;

use tokio::sync::{Notify, mpsc};

use crate::browser::ap_client;
use crate::client::{Session, Snapshot, attach};
use crate::discovery::Candidate;
use crate::model::{MountChip, parse_submission_intent};

mod feeds;
mod tails;
use tails::{hint_tail, output_tail};

/// Debounce between an owner event and the re-read it triggers.
const COALESCE: Duration = Duration::from_millis(120);
/// Safety-net refresh while attached (activity timers, missed hints).
pub(crate) const HEARTBEAT: Duration = Duration::from_secs(4);

pub type Key = String;

/// Controls are resolved against the observed boot and concrete Agent at dispatch.
#[derive(Debug)]
pub enum Control {
    Interrupt,
    ContinueQueue,
    DiscardQueue,
    Delegation(&'static str, u64),
    SelectProjectCwd(String),
    Rollback { turns: usize, tape: u64 },
}

#[derive(Debug)]
pub enum Intent {
    Attach {
        candidate: Candidate,
        epoch: u64,
    },
    Detach(Key),
    ObserveAgents {
        key: Key,
        open: Vec<(String, u64)>,
    },
    FocusAgent {
        // The initial Live update may be in flight for an older selection.
        awaiting_attach: bool,
        key: Key,
        agent: String,
        epoch: u64,
    },
    Control {
        key: Key,
        agent: String,
        operation: Control,
    },
    InspectTape {
        request: crate::desktop::records::Request,
        key: Key,
        path: String,
        reply: tokio::sync::oneshot::Sender<crate::desktop::records::ResultPage>,
    },
    Namespace {
        key: Key,
        path: String,
        reply: tokio::sync::oneshot::Sender<crate::desktop::PageContent>,
    },
    ReferenceTargets {
        key: Key,
        path: String,
        agent: Option<String>,
        reply: tokio::sync::oneshot::Sender<Vec<String>>,
    },
    FirstInput {
        model: Option<crate::submissions::Selection>,
        key: Key,
        agent: String,
        body: String,
    },
    SubmitScoped {
        model: Option<crate::submissions::Selection>,
        key: Key,
        agent: String,
        body: String,
        steer: bool,
        mounts: Vec<MountChip>,
    },
    Keep {
        key: Key,
        request: Box<alan_agent_protocol::PromoteAgentRequest>,
    },
    Resume {
        key: Key,
        request: alan_agent_protocol::ResumeWorkRequest,
    },
    NewAgent {
        key: Key,
        request: alan_agent_protocol::NewAgentRequest,
    },
    Submit {
        model: Option<crate::submissions::Selection>,
        agent: String,
        key: Key,
        body: String,
        steer: bool,
        mounts: Vec<MountChip>,
    },
    Respond {
        key: Key,
        agent: String,
        request_id: String,
        follow: Option<(String, Option<String>)>,
        bytes: Vec<u8>,
    },
    RevokeHostGrant {
        key: Key,
        grant_id: String,
    },
    Browser(crate::browser::BrowserIntent),
    Quartermaster(crate::quartermaster::QuartermasterIntent),
    Memory(crate::memory::MemoryIntent),
}

#[derive(Debug)]
pub enum Update {
    Recovered(Vec<crate::submissions::recovery::Recovered>),
    Answered {
        saved: bool,
        key: Key,
        agent: String,
        submission: String,
    },
    TileSnapshot {
        key: Key,
        ticket: u64,
        snap: Box<Snapshot>,
    },
    TileOutput {
        key: Key,
        agent: String,
        ticket: u64,
        end_offset: u64,
        text: String,
    },
    Peers {
        key: Key,
        epoch: u64,
        peers: Vec<crate::client::Peer>,
        observed: Option<std::time::Instant>,
    },
    Attaching {
        key: Key,
        epoch: u64,
    },
    Live {
        key: Key,
        agent: String,
        epoch: u64,
    },
    Snapshot {
        key: Key,
        epoch: u64,
        snap: Box<Snapshot>,
    },
    Output {
        key: Key,
        agent: String,
        epoch: u64,
        end_offset: u64,
        text: String,
    },
    Lost {
        key: Key,
        reason: String,
    },
    Detached(Key),
    Receipt {
        key: Key,
        message: String,
        ok: bool,
    },
    InputEnded {
        key: Key,
        agent: String,
        id: String,
        status: alan_agent_protocol::UiInputStatus,
        missed_steer: Option<String>,
    },
    InputWritten {
        key: Key,
        write: crate::submissions::InputWrite,
    },
    CreationFailed {
        request: alan_agent_protocol::NewAgentRequest,
        message: String,
    },
    SubmitFailed {
        agent: String,
        key: Key,
        body: String,
        mounts: Vec<MountChip>,
        message: String,
    },
    Browser(crate::browser::BrowserUpdate),
    Quartermaster(crate::quartermaster::QuartermasterUpdate),
    Memory(crate::memory::MemoryUpdate),
}

pub struct Bridge {
    // A recording bridge must never discover or attach the developer's Host.
    pub(crate) inspect_canonical: fn() -> Result<Candidate, crate::discovery::Rejection>,
    intents: mpsc::UnboundedSender<Intent>,
}

impl Bridge {
    #[cfg(test)]
    pub(crate) fn recording() -> (Self, mpsc::UnboundedReceiver<Intent>) {
        let (intents, rx) = mpsc::unbounded_channel();
        (
            Self {
                intents,
                inspect_canonical: || Err(crate::discovery::Rejection::Missing),
            },
            rx,
        )
    }
    /// Start the worker thread; updates arrive on the returned receiver.
    pub fn start() -> (Self, mpsc::UnboundedReceiver<Update>) {
        let (intent_tx, intent_rx) = mpsc::unbounded_channel();
        let (update_tx, update_rx) = mpsc::unbounded_channel();
        if let Err(err) = std::thread::Builder::new()
            .name("alan-ap-worker".into())
            .spawn(move || {
                let mut builder = tokio::runtime::Builder::new_multi_thread();
                match builder.worker_threads(2).enable_all().build() {
                    Ok(rt) => rt.block_on(run(intent_rx, update_tx)),
                    Err(err) => tracing::error!(error = %err, "failed to build tokio runtime"),
                }
            })
        {
            tracing::error!(error = %err, "failed to spawn worker thread");
        }
        (
            Self {
                intents: intent_tx,
                inspect_canonical: crate::discovery::inspect_canonical,
            },
            update_rx,
        )
    }
    pub fn send(&self, intent: Intent) {
        let _ = self.try_send(intent);
    }
    pub(crate) fn try_send(&self, intent: Intent) -> bool {
        self.intents.send(intent).is_ok()
    }
}

type Commands = mpsc::UnboundedSender<Intent>;

async fn run(mut intents: mpsc::UnboundedReceiver<Intent>, updates: mpsc::UnboundedSender<Update>) {
    let mut sessions: HashMap<Key, (Commands, tokio::task::JoinHandle<()>)> = HashMap::new();
    while let Some(intent) = intents.recv().await {
        match intent {
            Intent::Attach { candidate, epoch } => {
                let key = candidate.status.boot_id.clone();
                if sessions.get(&key).is_some_and(|(_, h)| !h.is_finished()) {
                    continue;
                }
                let (tx, rx) = mpsc::unbounded_channel();
                let handle = tokio::spawn(instance(candidate, epoch, rx, updates.clone()));
                sessions.insert(key, (tx, handle));
            }
            Intent::Detach(key) => {
                if let Some((_, handle)) = sessions.remove(&key) {
                    handle.abort();
                }
                let _ = updates.send(Update::Detached(key));
            }
            other => {
                let key = match &other {
                    Intent::InspectTape { key, .. }
                    | Intent::Namespace { key, .. }
                    | Intent::ReferenceTargets { key, .. }
                    | Intent::FirstInput { key, .. }
                    | Intent::SubmitScoped { key, .. }
                    | Intent::Resume { key, .. }
                    | Intent::Keep { key, .. }
                    | Intent::NewAgent { key, .. }
                    | Intent::Submit { key, .. }
                    | Intent::Respond { key, .. }
                    | Intent::RevokeHostGrant { key, .. }
                    | Intent::ObserveAgents { key, .. }
                    | Intent::FocusAgent { key, .. }
                    | Intent::Control { key, .. } => key.clone(),
                    Intent::Browser(cmd) => cmd.key.clone(),
                    Intent::Quartermaster(cmd) => cmd.key.clone(),
                    Intent::Memory(cmd) => cmd.key.clone(),
                    _ => continue,
                };
                let rejected = match sessions.get(&key) {
                    Some((tx, _)) => tx.send(other).err().map(|e| e.0),
                    None => Some(other),
                };
                if let Some(intent) = rejected {
                    reject_write(intent, &updates);
                }
            }
        }
    }
    for (_, (_, handle)) in sessions {
        handle.abort();
    }
}

fn reject_write(intent: Intent, updates: &mpsc::UnboundedSender<Update>) {
    let message = "Agent unavailable. Operation withheld.".to_string();
    let update = match intent {
        Intent::FirstInput {
            key, agent, body, ..
        } => submit_failed(key, agent, body, vec![], message),
        Intent::SubmitScoped {
            key,
            agent,
            body,
            mounts,
            ..
        }
        | Intent::Submit {
            key,
            agent,
            body,
            mounts,
            ..
        } => submit_failed(key, agent, body, mounts, message),
        Intent::NewAgent { request, .. } => Update::CreationFailed { request, message },
        Intent::Resume { key, .. }
        | Intent::Keep { key, .. }
        | Intent::Control { key, .. }
        | Intent::Respond { key, .. }
        | Intent::RevokeHostGrant { key, .. } => Update::Receipt {
            key,
            message,
            ok: false,
        },
        Intent::Browser(cmd) => Update::Browser(ap_client::reject_intent(cmd, message)),
        Intent::Quartermaster(cmd) => {
            Update::Quartermaster(crate::quartermaster::ap_client::reject_intent(cmd, message))
        }
        Intent::Memory(cmd) => {
            Update::Memory(crate::memory::ap_client::reject_intent(cmd, message))
        }
        _ => return,
    };
    let _ = updates.send(update);
}

/// Supervises one attachment; reconnects only while the same boot is listed.
async fn instance(
    candidate: Candidate,
    initial_epoch: u64,
    mut commands: mpsc::UnboundedReceiver<Intent>,
    updates: mpsc::UnboundedSender<Update>,
) {
    supervise(candidate, initial_epoch, &mut commands, &updates).await;
    // The sender may have enqueued writes during a failed refresh. Close before
    // draining so concurrent sends either land here or fail at the router.
    commands.close();
    while let Ok(intent) = commands.try_recv() {
        reject_write(intent, &updates);
    }
}

async fn supervise(
    candidate: Candidate,
    initial_epoch: u64,
    commands: &mut mpsc::UnboundedReceiver<Intent>,
    updates: &mpsc::UnboundedSender<Update>,
) {
    let key = candidate.status.boot_id.clone();
    let mut epoch = initial_epoch;
    let _ = updates.send(Update::Attaching {
        key: key.clone(),
        epoch,
    });
    let session = match attach(&candidate).await {
        Ok(session) => session,
        Err(err) => {
            let _ = updates.send(Update::Lost {
                key,
                reason: format!("{err:#}"),
            });
            return;
        }
    };
    // A view change must not orphan receipts for already sent child
    // inputs. Detaching the owning boot cancels its parked readers.
    let mut observers = tokio::task::JoinSet::new();
    if candidate.is_canonical() {
        observers.spawn(crate::submissions::recovery::restore(
            session.clone(),
            updates.clone(),
        ));
    }
    let mut feeds = feeds::Feeds::default();
    let _host = AbortOnDrop(vec![
        tokio::spawn(hint_tail(
            session.clone(),
            "/mnt/host-mount/events".into(),
            feeds.dirty.clone(),
        )),
        tokio::spawn(crate::quartermaster::ap_client::events_tail(
            session.clone(),
            key.clone(),
            feeds.dirty.clone(),
            updates.clone(),
        )),
    ]);
    loop {
        let root_agent = match session.root_agent().await {
            Ok(agent) => agent,
            Err(err) => {
                let _ = updates.send(Update::Lost {
                    key,
                    reason: format!("{err:#}"),
                });
                return;
            }
        };
        let active = root_agent;
        let _ = updates.send(Update::Live {
            key: key.clone(),
            agent: active.clone(),
            epoch,
        });
        let reason = match refresh_loop(
            &key,
            &session,
            &active,
            &mut epoch,
            true,
            &mut observers,
            &mut feeds,
            commands,
            updates,
        )
        .await
        {
            Follow::RootChanged => continue,
            Follow::Lost(reason) => reason,
        };
        let _ = updates.send(Update::Lost { key, reason });
        return;
    }
}

enum Follow {
    RootChanged,
    Lost(String),
}

struct AbortOnDrop(Vec<tokio::task::JoinHandle<()>>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        for handle in &self.0 {
            handle.abort();
        }
    }
}

/// A warning can replace the rollback snapshot in the same transition.
/// Consume only newly appended typed notices, coalescing a burst into one
/// hint. A missing stream, gap or reconnect establishes a fresh baseline.
async fn rollback_hint(session: &Session, agent: &str, cursor: &mut Option<u64>) -> Option<u64> {
    use alan_agent_protocol::{UI_SURFACE_VERSION, UiEvent, UiNoticeKind};
    let path = format!("{agent}/machine/ui/events");
    let end = session.shell.stat(&path).await.ok().map(|stat| stat.length);
    let start = std::mem::replace(cursor, end)?;
    let end = end?;
    let len = end
        .checked_sub(start)
        .filter(|len| *len > 0 && *len <= 64 * 1024)?;
    let bytes = session
        .shell
        .read_range_bounded(&path, start, Some(len), len, Duration::from_secs(1))
        .await
        .ok()?;
    bytes
        .split(|b| *b == b'\n')
        .any(|line| {
            matches!(
                serde_json::from_slice::<UiEvent>(line),
                Ok(UiEvent::Notice {snapshot}) if snapshot.version == UI_SURFACE_VERSION
                    && snapshot.kind == UiNoticeKind::Rollback
            )
        })
        .then_some(end)
}

// boot_setup::mount_standard_namespace_roots installs empty directory servers
// here. Seeing /mnt alone does not mean a Process has e.g. /mnt/work.
fn covers_path(mounts: &str, path: &str) -> bool {
    covers_path_access(mounts, path, false)
}

fn covers_path_access(mounts: &str, path: &str, require_rw: bool) -> bool {
    mounts.lines().any(|line| {
        matches!(line.rsplit_once(' '), Some((base, mode @ ("ro" | "rw")))
            if (!require_rw || mode == "rw")
                && !matches!(base, "/mnt" | "/lib" | "/bin")
                && base.starts_with('/')
                && std::path::Path::new(path).starts_with(base))
    })
}

#[allow(clippy::too_many_arguments, reason = "explicit loop state")]
async fn refresh_loop(
    key: &str,
    session: &Session,
    agent: &str,
    epoch: &mut u64,
    mut follows_root: bool,
    observers: &mut tokio::task::JoinSet<()>,
    feeds: &mut feeds::Feeds,
    commands: &mut mpsc::UnboundedReceiver<Intent>,
    updates: &mpsc::UnboundedSender<Update>,
) -> Follow {
    let signal = feeds.dirty.clone();
    let dirty = &signal;
    feeds.select(session, agent, *epoch, updates, None);
    let mut selected = feeds.selected(agent);
    let mut last: Option<Snapshot> = None;
    let mut current = agent.to_owned();
    loop {
        let agent = current.as_str();
        while observers.try_join_next().is_some() {}
        if follows_root {
            match session.root_agent().await {
                Ok(current) if current != agent => return Follow::RootChanged,
                Ok(_) => {}
                Err(err) => return Follow::Lost(format!("{err:#}")),
            }
        }
        tokio::select! {
            _ = dirty.notified() => feeds.refresh(agent),
            change=selected.changed()=>{
                if change.is_err(){return Follow::Lost("Agent reader closed".into());}
                let Some((read_epoch,result))=selected.borrow_and_update().clone() else {continue};
                if read_epoch!=*epoch {continue;}
                let snap=match result {
                    Ok(snap)=>snap,
                    Err(reason)=>return Follow::Lost(reason),
                };
                let _=updates.send(Update::Snapshot{key:key.into(),epoch:*epoch,snap:Box::new(snap.clone())});
                last=Some(snap);
            }
            command = commands.recv(), if last.is_some() => {
                let Some(command) = command else {
                    return Follow::Lost("detached".into());
                };
                while observers.try_join_next().is_some() {}
                match command {
                    Intent::ObserveAgents{open,..}=>feeds.select(session,agent,*epoch,updates,Some(open)),
                    Intent::FocusAgent { agent: target, epoch: next_epoch, awaiting_attach, .. } => {
                        // Only move the write cursor. Keep the Host, its readers and receipt
                        // observers intact. No command may use the previous process's evidence.
                        follows_root = last.take().is_some_and(|s| s.root_agent == target);
                        *epoch = next_epoch;
                        current = target;
                        feeds.select(session, &current, *epoch, updates, None);
                        selected = feeds.selected(&current);
                        if awaiting_attach {
                            let _ = updates.send(Update::Live {key:key.into(),agent:current.clone(),epoch:*epoch});
                        }
                    }
                    Intent::ReferenceTargets { path, agent, reply, .. } => {
                        let Some(snap) = &last else {continue};
                        let candidates: Vec<_> = snap.processes.iter()
                            .filter(|p| p.status == "running" && agent.as_ref().is_none_or(|a| *a == p.agent_path))
                            .map(|p| (p.pid, p.agent_path.clone())).collect();
                        let shell = session.shell.clone();
                        observers.spawn(async move {
                            let mut agents = Vec::new();
                            for (pid, agent) in candidates {
                                if reply.is_closed() { return; }
                                let file = format!("/proc/{pid}/namespace");
                                if let Ok(bytes) = shell.read_range_bounded(&file, 0, None, 64 * 1024, Duration::from_secs(1)).await
                                    && let Ok(mounts) = std::str::from_utf8(&bytes)
                                    && covers_path(mounts, &path)
                                {
                                    agents.push(agent);
                                }
                            }
                            let _ = reply.send(agents);
                        });
                    }
                    Intent::InspectTape { request, path, reply, .. } => {
                        let session=session.clone();
                        observers.spawn(async move {
                            let _=reply.send(crate::desktop::records::read(&session,&path,request).await);
                        });
                    }
                    Intent::Namespace { path, reply, .. } => {
                        let _ = reply.send(crate::desktop::read_page(session, &path, agent).await);
                    }
                    Intent::Browser(cmd) => ap_client::handle_intent(session, cmd, dirty, updates).await,
                    Intent::Quartermaster(cmd) => {
                        let session = session.clone();
                        let dirty = std::sync::Arc::clone(dirty);
                        let updates = updates.clone();
                        observers.spawn(async move {
                            crate::quartermaster::ap_client::handle_intent(
                                &session, cmd, &dirty, &updates,
                            )
                            .await;
                        });
                    }
                    Intent::Memory(cmd) => {
                        let session = session.clone();
                        let updates = updates.clone();
                        observers.spawn(async move {
                            crate::memory::ap_client::handle_intent(&session, cmd, &updates).await;
                        });
                    }
                    Intent::RevokeHostGrant { key: req_key, grant_id } => {
                        let res = if req_key == session.boot_id { session.revoke_host_mount(&grant_id).await } else { Err(anyhow::anyhow!("Host changed before revocation")) };
                        let (ok, message) = match res {
                            Ok(()) => { dirty.notify_one(); (true, format!("Revoked host mount lease {grant_id}")) }
                            Err(err) => (false, format!("Revoke failed: {err:#}")),
                        };
                        let _ = updates.send(Update::Receipt { key: req_key, message, ok });
                    }
                    other if last.as_ref().is_some_and(|s|s.child_issue.is_some())=>{
                        reject_write(other,updates);
                    }
                    other => {
                        let Ok(observer) = crate::submissions::observe_receipt(session,agent,!follows_root,&other).await else {
                            reject_write(other,updates);
                            continue;
                        };
                        let steer = match &other {
                            Intent::Submit { body, steer: true, .. }
                            | Intent::SubmitScoped { body, steer: true, .. } => Some(body.clone()),
                            _ => None,
                        };
                        let update = execute(session, agent, other).await;
                        let watch = match (&update, observer) {
                            (Update::Answered{agent,submission,..}, Some((target,tail,partial))) if agent==&target =>
                                Some((target,tail,partial,submission.clone())),
                            (Update::InputWritten{write, ..}, Some((target,tail,partial))) if write.agent==target =>
                                Some((target,tail,partial,write.id.clone())),
                            _ => None,
                        };
                        let _ = updates.send(update);
                        feeds.refresh(agent);
                        if let Some((agent,tail,partial,id)) = watch {
                            let tx = updates.clone();
                            let key = key.to_owned();
                            observers.spawn(async move {
                                if let Some((status, missed)) = crate::submissions::wait_for_receipt(tail, &id,partial).await {
                                    let _ = tx.send(Update::InputEnded {key, agent, id, status, missed_steer: steer.filter(|_| missed)});
                                }
                            });
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn validate_mount_target(
    agent: &str,
    root_agent: Option<&str>,
    mounts: &[MountChip],
) -> Option<String> {
    if mounts.is_empty()
        || mounts
            .iter()
            .all(|chip| chip.grant_id.is_some() && chip.namespace_path.is_some())
    {
        return None;
    }
    let Some(root) = root_agent.filter(|r| !r.is_empty()) else {
        return Some("Root Agent unavailable; cannot verify Host Mount target".into());
    };
    if agent != root {
        Some(format!(
            "Host mounts apply to Root ({root}); switch to Root before mounting"
        ))
    } else {
        None
    }
}

fn submit_failed(
    key: Key,
    agent: String,
    body: String,
    mounts: Vec<MountChip>,
    message: impl Into<String>,
) -> Update {
    Update::SubmitFailed {
        agent,
        key,
        body,
        mounts,
        message: message.into(),
    }
}

async fn execute(session: &Session, agent: &str, command: Intent) -> Update {
    let command = match command {
        Intent::FirstInput {
            model,
            key,
            agent: target,
            body,
        } => {
            if session.root_agent().await.ok().as_deref() != Some(target.as_str()) {
                return submit_failed(key, target, body, vec![], "Root changed before delivery");
            }
            Intent::Submit {
                model,
                key,
                agent: target,
                body,
                steer: false,
                mounts: vec![],
            }
        }
        Intent::SubmitScoped {
            model,
            key,
            agent: target,
            body,
            steer,
            mounts,
        } => {
            if key != session.boot_id {
                return submit_failed(key, target, body, mounts, "Host changed before delivery");
            }
            let pid = target
                .strip_prefix("/agent/")
                .and_then(|s| s.parse::<u64>().ok());
            let exited = match pid {
                Some(p) => session
                    .shell
                    .cat(&format!("/proc/{p}/status"))
                    .await
                    .ok()
                    .is_some_and(|b| String::from_utf8_lossy(&b).trim() != "running"),
                None => target != "/agent/root",
            };
            if exited || session.shell.stat(&target).await.is_err() {
                let msg = "Target agent unavailable before delivery";
                return submit_failed(key, target, body, mounts, msg);
            }
            return match session
                .submit_draft(&target, &body, steer, &mounts, model)
                .await
            {
                Ok(write) => Update::InputWritten { key, write },
                Err(err) => submit_failed(key, target, body, mounts, format!("{err:#}")),
            };
        }
        other => other,
    };
    let work_result = |key, result: anyhow::Result<crate::submissions::InputWrite>| match result {
        Ok(write) => Update::InputWritten { key, write },
        Err(error) => Update::Receipt {
            key,
            ok: false,
            message: format!("Work · {error:#}"),
        },
    };
    match command {
        Intent::Resume { key, request } => work_result(key, session.resume_work(&request).await),
        Intent::Keep { key, request } => work_result(key, session.keep(agent, &request).await),
        Intent::NewAgent { key, request } => {
            let result = if key == session.boot_id {
                session.new_agent(&request).await
            } else {
                Err(anyhow::anyhow!("Host changed"))
            };
            match result {
                Ok(write) => Update::InputWritten { key, write },
                Err(err) => Update::CreationFailed {
                    request,
                    message: format!("{err:#}"),
                },
            }
        }
        Intent::Submit {
            model,
            agent: target,
            key,
            body,
            steer,
            mounts,
        } => {
            if key != session.boot_id || target != agent {
                return submit_failed(key, target, body, mounts, "Agent changed before delivery");
            }
            if let Err(msg) = parse_submission_intent(&body) {
                return submit_failed(key, target, body, mounts, msg);
            }
            let resolved_root = if !mounts.is_empty() {
                session.root_agent().await.ok()
            } else {
                None
            };
            if let Some(message) = validate_mount_target(agent, resolved_root.as_deref(), &mounts) {
                return submit_failed(key, target, body, mounts, message);
            }
            let has_grant_chip = mounts
                .iter()
                .any(|c| c.grant_id.is_some() && c.namespace_path.is_some());
            let agent_namespace = if has_grant_chip
                && let Some(pid) = agent
                    .strip_prefix("/agent/")
                    .and_then(|s| s.parse::<u64>().ok())
            {
                let ns_file = format!("/proc/{pid}/namespace");
                session
                    .shell
                    .read_range_bounded(&ns_file, 0, None, 64 * 1024, Duration::from_secs(1))
                    .await
                    .ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok())
            } else {
                None
            };
            let mut resolved_mounts = Vec::with_capacity(mounts.len());
            for chip in &mounts {
                if let (Some(grant_id), Some(ns_path)) = (&chip.grant_id, &chip.namespace_path)
                    && session
                        .has_active_grant(grant_id, ns_path, chip.read_write)
                        .await
                    && agent_namespace
                        .as_deref()
                        .is_some_and(|ns| covers_path_access(ns, ns_path, chip.read_write))
                {
                    resolved_mounts.push(
                        MountChip::new(chip.path.clone(), chip.read_write)
                            .with_grant(grant_id.clone(), ns_path.clone()),
                    );
                    continue;
                }
                if resolved_root.as_deref() != Some(agent) {
                    return submit_failed(
                        key,
                        target,
                        body,
                        mounts,
                        "Adding new host mounts to an already-open scoped Workstream is not yet supported; attach mounts when opening the Workstream",
                    );
                }
                match session.mount_host_path(&chip.path, chip.read_write).await {
                    Ok(grant_ref) => resolved_mounts.push(
                        MountChip::new(chip.path.clone(), chip.read_write)
                            .with_grant(grant_ref.grant_id, grant_ref.namespace_path),
                    ),
                    Err(err) => {
                        let msg = format!("Host mount failed: {err:#}");
                        return submit_failed(key, target, body, mounts, msg);
                    }
                }
            }
            match session
                .submit_draft(&target, &body, steer, &resolved_mounts, model)
                .await
            {
                Ok(write) => Update::InputWritten { key, write },
                Err(err) => submit_failed(key, target, body, mounts, format!("{err:#}")),
            }
        }
        Intent::Respond {
            key,
            agent: target_agent,
            request_id,
            follow,
            bytes,
        } => {
            if key != session.boot_id
                || (target_agent != agent && !session.agent_live(&target_agent).await)
            {
                return Update::Receipt {
                    key,
                    message: format!(
                        "Stale decision ({target_agent} no longer active); answer withheld"
                    ),
                    ok: false,
                };
            }
            let outcome = crate::submissions::recovery::respond(
                session,
                &target_agent,
                &request_id,
                follow.as_ref(),
                &bytes,
            )
            .await;
            match outcome {
                Ok(saved) => match follow {
                    Some((submission, _)) => Update::Answered {
                        saved,
                        key,
                        agent: target_agent,
                        submission,
                    },
                    None => Update::Receipt {
                        key,
                        message: "Answer delivered".into(),
                        ok: true,
                    },
                },
                Err(err) => Update::Receipt {
                    key,
                    message: format!("{err:#}"),
                    ok: false,
                },
            }
        }
        Intent::Control {
            key,
            agent: target,
            operation,
        } => {
            let result = apply_control(session, agent, &key, &target, operation).await;
            Update::Receipt {
                key,
                ok: result.is_ok(),
                message: result.unwrap_or_else(|err| format!("{err:#}")),
            }
        }
        other => Update::Receipt {
            key: String::new(),
            message: format!("Ignored {other:?}"),
            ok: true,
        },
    }
}

async fn apply_control(
    session: &Session,
    active: &str,
    boot: &str,
    target: &str,
    operation: Control,
) -> anyhow::Result<String> {
    let is_scoped_control = matches!(
        operation,
        Control::Delegation(_, _) | Control::SelectProjectCwd(_)
    );
    anyhow::ensure!(
        boot == session.boot_id
            && (is_scoped_control || target == active)
            && target
                .strip_prefix("/agent/")
                .is_some_and(|pid| pid.parse::<u64>().is_ok()),
        "Agent changed before control dispatch"
    );
    let (command, message) = match operation {
        Control::Interrupt => ("interrupt".into(), "Stop requested"),
        Control::ContinueQueue => ("queue-v1 continue".into(), "Queue resume requested"),
        Control::DiscardQueue => ("queue-v1 discard".into(), "Queue discard requested"),
        Control::Delegation(verb, revision) => {
            (format!("{verb} {revision}"), "Client access updated")
        }
        Control::SelectProjectCwd(path) => (
            format!(
                "project-cwd-v1 {}",
                serde_json::json!({ "id": crate::client::fresh_uuid_v4(), "path": path })
            ),
            "Project directory selected",
        ),
        Control::Rollback { turns, tape } => {
            session.rollback(target, turns, tape).await?;
            return Ok("Rolled back in memory only".into());
        }
    };
    session.control(target, &command).await?;
    Ok(message.into())
}

#[cfg(test)]
#[path = "worker_delta_tests.rs"]
mod delta_tests;
#[cfg(test)]
#[path = "worker/tests.rs"]
mod tests;
