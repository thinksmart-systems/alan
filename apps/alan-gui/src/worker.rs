//! Worker ↔ UI bridge.
//!
//! A dedicated thread owns a Tokio runtime and every aP session. The UI sends
//! [`Intent`]s and receives [`Update`]s; owner events are only invalidation
//! hints that trigger bounded re-reads, so a missed hint costs latency, never
//! correctness. Dropping the bridge (closing the App) detaches every session
//! without touching the instances themselves.

use std::collections::HashMap;
use std::time::Duration;

use alan_agent_protocol::{InputIntent, InputMode};
use tokio::sync::{Notify, mpsc};

use crate::client::{Session, Snapshot, attach};
use crate::discovery::Candidate;
use crate::model::{
    FsEntry, FsPreview, MountChip, Utf8Carry, format_prompt_with_mounts, parse_submission_intent,
};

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
    Rollback { turns: usize, tape: u64 },
}

#[derive(Debug)]
pub enum Intent {
    Attach {
        candidate: Candidate,
        epoch: u64,
    },
    Detach(Key),
    FocusAgent {
        key: Key,
        agent: String,
        epoch: u64,
    },
    Browse {
        key: Key,
        path: String,
    },
    Preview {
        key: Key,
        path: String,
    },
    Control {
        key: Key,
        agent: String,
        operation: Control,
    },
    Namespace {
        key: Key,
        path: String,
        seq: u64,
    },
    FirstInput {
        key: Key,
        agent: String,
        body: String,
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
        bytes: Vec<u8>,
    },
}

#[derive(Debug)]
pub enum Update {
    Peers {
        key: Key,
        epoch: u64,
        agent: String,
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
    FsDir {
        key: Key,
        path: String,
        entries: Vec<FsEntry>,
    },
    FsFile {
        key: Key,
        preview: FsPreview,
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
    Namespace {
        key: Key,
        seq: u64,
        page: crate::desktop::PageContent,
    },
    InputEnded {
        key: Key,
        agent: String,
        id: String,
        status: alan_agent_protocol::UiInputStatus,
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
}

pub struct Bridge {
    intents: mpsc::UnboundedSender<Intent>,
}

impl Bridge {
    #[cfg(test)]
    pub(crate) fn recording() -> (Self, mpsc::UnboundedReceiver<Intent>) {
        let (intents, rx) = mpsc::unbounded_channel();
        (Self { intents }, rx)
    }
    /// Start the worker thread; updates arrive on the returned receiver.
    pub fn start() -> (Self, mpsc::UnboundedReceiver<Update>) {
        let (intent_tx, intent_rx) = mpsc::unbounded_channel();
        let (update_tx, update_rx) = mpsc::unbounded_channel();
        std::thread::Builder::new()
            .name("alan-ap-worker".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("tokio runtime");
                runtime.block_on(run(intent_rx, update_tx));
            })
            .expect("spawn worker thread");
        (Self { intents: intent_tx }, update_rx)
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
                    Intent::Namespace { key, .. }
                    | Intent::FirstInput { key, .. }
                    | Intent::Resume { key, .. }
                    | Intent::Keep { key, .. }
                    | Intent::NewAgent { key, .. }
                    | Intent::Submit { key, .. }
                    | Intent::Respond { key, .. }
                    | Intent::FocusAgent { key, .. }
                    | Intent::Browse { key, .. }
                    | Intent::Preview { key, .. }
                    | Intent::Control { key, .. } => key.clone(),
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
        Intent::FirstInput { key, agent, body } => Update::SubmitFailed {
            key,
            agent,
            body,
            mounts: vec![],
            message,
        },
        Intent::NewAgent { request, .. } => Update::CreationFailed { request, message },
        Intent::Submit {
            key,
            agent,
            body,
            mounts,
            ..
        } => Update::SubmitFailed {
            key,
            agent,
            body,
            mounts,
            message,
        },
        Intent::Resume { key, .. }
        | Intent::Keep { key, .. }
        | Intent::Control { key, .. }
        | Intent::Respond { key, .. } => Update::Receipt {
            key,
            message,
            ok: false,
        },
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
    let mut target_agent: Option<String> = None;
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
        if target_agent.as_deref() == Some(root_agent.as_str()) {
            target_agent = None;
        }
        let active = target_agent.clone().unwrap_or(root_agent);
        let reason = match follow(
            &key,
            &session,
            &active,
            &mut epoch,
            &mut target_agent,
            &mut observers,
            commands,
            updates,
        )
        .await
        {
            Follow::AgentChanged => continue,
            Follow::Lost(reason) => reason,
        };
        let _ = updates.send(Update::Lost { key, reason });
        return;
    }
}

enum Follow {
    AgentChanged,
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

#[allow(clippy::too_many_arguments)]
async fn follow(
    key: &str,
    session: &Session,
    agent: &str,
    epoch: &mut u64,
    next_agent: &mut Option<String>,
    observers: &mut tokio::task::JoinSet<()>,
    commands: &mut mpsc::UnboundedReceiver<Intent>,
    updates: &mpsc::UnboundedSender<Update>,
) -> Follow {
    let cur_epoch = *epoch;
    let _ = updates.send(Update::Live {
        key: key.to_string(),
        agent: agent.to_string(),
        epoch: cur_epoch,
    });
    let dirty = std::sync::Arc::new(Notify::new());
    let mut tails = Vec::new();
    for stream in ["events", "requests/events", "actions/events"] {
        tails.push(tokio::spawn(hint_tail(
            session.clone(),
            format!("{agent}/{stream}"),
            dirty.clone(),
        )));
    }
    tails.push(tokio::spawn(output_tail(
        session.clone(),
        agent.to_string(),
        cur_epoch,
        key.to_string(),
        updates.clone(),
    )));
    let background = session.clone();
    let tx = updates.clone();
    let boot = key.to_owned();
    let path = agent.to_owned();
    tails.push(tokio::spawn(async move {
        loop {
            let start = std::time::Instant::now();
            let (peers, complete) = background.peers(&path).await.unwrap_or_default();
            if tx
                .send(Update::Peers {
                    key: boot.clone(),
                    epoch: cur_epoch,
                    agent: path.clone(),
                    peers,
                    observed: complete.then_some(start),
                })
                .is_err()
            {
                break;
            }
            tokio::time::sleep(HEARTBEAT).await;
        }
    }));
    let _tail_guard = AbortOnDrop(tails);
    refresh_loop(
        key, session, agent, epoch, next_agent, observers, &dirty, commands, updates,
    )
    .await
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

#[allow(clippy::too_many_arguments)]
async fn refresh_loop(
    key: &str,
    session: &Session,
    agent: &str,
    epoch: &mut u64,
    next_agent: &mut Option<String>,
    observers: &mut tokio::task::JoinSet<()>,
    dirty: &Notify,
    commands: &mut mpsc::UnboundedReceiver<Intent>,
    updates: &mpsc::UnboundedSender<Update>,
) -> Follow {
    let mut last: Option<Snapshot> = None;
    let mut cursor = None;
    let mut published = std::time::Instant::now();
    loop {
        // Every wakeup (hint, heartbeat or own write) ends in one bounded re-read.
        tokio::time::sleep(COALESCE).await;
        if next_agent.is_none() {
            match session.root_agent().await {
                Ok(current) if current != agent => return Follow::AgentChanged,
                Ok(_) => {}
                Err(err) => return Follow::Lost(format!("{err:#}")),
            }
        }
        let start = std::time::Instant::now();
        let mut snapshot = match session.snapshot(agent).await {
            Ok(snapshot) => snapshot,
            Err(err) => return Follow::Lost(format!("{err:#}")),
        };
        snapshot.rollback_event = rollback_hint(session, agent, &mut cursor)
            .await
            .or_else(|| last.as_ref().and_then(|s| s.rollback_event));
        if last.as_ref() != Some(&snapshot) || published.elapsed() >= HEARTBEAT {
            last = Some(snapshot.clone());
            published = start;
            snapshot.observed = Some(start);
            let _ = updates.send(Update::Snapshot {
                key: key.to_string(),
                epoch: *epoch,
                snap: Box::new(snapshot),
            });
        }
        tokio::select! {
            _ = dirty.notified() => {}
            _ = tokio::time::sleep(HEARTBEAT) => {}
            command = commands.recv() => {
                let Some(command) = command else {
                    return Follow::Lost("detached".into());
                };
                match command {
                    Intent::FocusAgent { agent: target, epoch: next_epoch, .. } => {
                        *epoch = next_epoch;
                        *next_agent = Some(target);
                        return Follow::AgentChanged;
                    }
                    Intent::Namespace{path,seq,..}=>{
                        let page=crate::desktop::read_page(session,&path).await;
                        let _=updates.send(Update::Namespace{key:key.into(),seq,page});
                    }
                    Intent::Browse { path, .. } => {
                        match session.list_dir(&path).await {
                            Ok(entries) => {
                                let _ = updates.send(Update::FsDir {
                                    key: key.to_string(),
                                    path,
                                    entries,
                                });
                            }
                            Err(err) => {
                                let _ = updates.send(Update::Receipt {
                                    key: key.to_string(),
                                    message: format!("{err:#}"),
                                    ok: false,
                                });
                            }
                        }
                    }
                    Intent::Preview { path, .. } => {
                        match session.read_preview(&path).await {
                            Ok(preview) => {
                                let _ = updates.send(Update::FsFile {
                                    key: key.to_string(),
                                    preview,
                                });
                            }
                            Err(err) => {
                                let _ = updates.send(Update::Receipt {
                                    key: key.to_string(),
                                    message: format!("{err:#}"),
                                    ok: false,
                                });
                            }
                        }
                    }
                    other if last.as_ref().is_some_and(|s|s.child_issue.is_some())=>{
                        reject_write(other,updates);
                    }
                    other => {
                        while observers.try_join_next().is_some() {}
                        let Ok(observer) = crate::submissions::observe_receipt(session,agent,next_agent.is_some(),&other).await else {
                            reject_write(other,updates);
                            continue;
                        };
                        let update = execute(session, agent, other).await;
                        let watch = match (&update, observer) {
                            (Update::InputWritten{write, ..}, Some((target,tail,partial))) if write.agent==target =>
                                Some((target,tail,partial,write.id.clone())),
                            _ => None,
                        };
                        let _ = updates.send(update);
                        if let Some((agent,tail,partial,id)) = watch {
                            let tx = updates.clone();
                            let key = key.to_owned();
                            observers.spawn(async move {
                                if let Some(status) = crate::submissions::wait_for_receipt(tail, &id,partial).await {
                                    let _ = tx.send(Update::InputEnded {key, agent, id, status});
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
    if mounts.is_empty() {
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

pub(crate) fn prepare_submission_payload(
    raw_body: &str,
    steer: bool,
    resolved_mounts: &[MountChip],
) -> Result<(InputIntent, InputMode, String), &'static str> {
    let (intent, parsed_body) = parse_submission_intent(raw_body)?;
    let mode = if steer && intent != InputIntent::Command {
        InputMode::Steer
    } else {
        InputMode::FollowUp
    };
    let effective_body = if intent == InputIntent::Command {
        parsed_body
    } else {
        format_prompt_with_mounts(&parsed_body, resolved_mounts)
    };
    Ok((intent, mode, effective_body))
}

async fn execute(session: &Session, agent: &str, command: Intent) -> Update {
    let command = match command {
        Intent::FirstInput {
            key,
            agent: target,
            body,
        } => {
            if session.root_agent().await.ok().as_deref() != Some(target.as_str()) {
                return Update::SubmitFailed {
                    key,
                    agent: target,
                    body,
                    mounts: vec![],
                    message: "Root changed before delivery".into(),
                };
            }
            Intent::Submit {
                key,
                agent: target,
                body,
                steer: false,
                mounts: vec![],
            }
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
            agent: target,
            key,
            body,
            steer,
            mounts,
        } => {
            if key != session.boot_id || target != agent {
                return Update::SubmitFailed {
                    key,
                    agent: target,
                    body,
                    mounts,
                    message: "Agent changed before delivery".into(),
                };
            }
            if let Err(msg) = parse_submission_intent(&body) {
                return Update::SubmitFailed {
                    agent: target,
                    key,
                    body,
                    mounts,
                    message: msg.into(),
                };
            }
            let resolved_root = if !mounts.is_empty() {
                session.root_agent().await.ok()
            } else {
                None
            };
            let effective_root = resolved_root.as_deref();
            if let Some(message) = validate_mount_target(agent, effective_root, &mounts) {
                return Update::SubmitFailed {
                    agent: target,
                    key,
                    body,
                    mounts,
                    message,
                };
            }
            let mut resolved_mounts = Vec::with_capacity(mounts.len());
            for chip in &mounts {
                if let (Some(grant_id), Some(ns_path)) = (&chip.grant_id, &chip.namespace_path)
                    && session
                        .has_active_grant(grant_id, ns_path, chip.read_write)
                        .await
                {
                    resolved_mounts.push(
                        MountChip::new(chip.path.clone(), chip.read_write)
                            .with_grant(grant_id.clone(), ns_path.clone()),
                    );
                    continue;
                }
                match session.mount_host_path(&chip.path, chip.read_write).await {
                    Ok(grant_ref) => resolved_mounts.push(
                        MountChip::new(chip.path.clone(), chip.read_write)
                            .with_grant(grant_ref.grant_id, grant_ref.namespace_path),
                    ),
                    Err(err) => {
                        return Update::SubmitFailed {
                            agent: target,
                            key,
                            body,
                            mounts,
                            message: format!("Host mount failed: {err:#}"),
                        };
                    }
                }
            }
            let (intent, mode, effective_body) =
                match prepare_submission_payload(&body, steer, &resolved_mounts) {
                    Ok(payload) => payload,
                    Err(msg) => {
                        return Update::SubmitFailed {
                            agent: target,
                            key,
                            body,
                            mounts,
                            message: msg.into(),
                        };
                    }
                };
            match session.submit(agent, intent, &effective_body, mode).await {
                Ok(mut write) => {
                    write.preview = crate::state::preview(&body, 80);
                    Update::InputWritten { key, write }
                }
                Err(err) => Update::SubmitFailed {
                    agent: target,
                    key,
                    body,
                    mounts,
                    message: format!("{err:#}"),
                },
            }
        }
        Intent::Respond {
            key,
            agent: target_agent,
            request_id,
            bytes,
        } => {
            if key != session.boot_id || target_agent != agent {
                return Update::Receipt {
                    key,
                    message: format!(
                        "Stale decision ({target_agent} replaced by {agent}); answer withheld"
                    ),
                    ok: false,
                };
            }
            match session.respond(&target_agent, &request_id, &bytes).await {
                Ok(()) => Update::Receipt {
                    key,
                    message: "Answer delivered".into(),
                    ok: true,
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
    anyhow::ensure!(
        boot == session.boot_id
            && target == active
            && target
                .strip_prefix("/agent/")
                .is_some_and(|pid| pid.parse::<u64>().is_ok()),
        "Agent changed before control dispatch"
    );
    let message = match operation {
        Control::Interrupt => {
            session.interrupt(target).await?;
            "Stop requested"
        }
        Control::ContinueQueue => {
            session.continue_queue(target).await?;
            "Queue resume requested"
        }
        Control::Rollback { turns, tape } => {
            session.rollback(target, turns, tape).await?;
            "Rolled back in memory only"
        }
    };
    Ok(message.into())
}

/// Any bytes on an owner event stream mark the projection dirty.
async fn hint_tail(session: Session, path: String, dirty: std::sync::Arc<Notify>) {
    let Ok(length) = session.shell.stat(&path).await.map(|s| s.length) else {
        return;
    };
    let Ok(mut tail) = session.shell.tail_from(&path, length).await else {
        return;
    };
    while let Ok(bytes) = tail.read(4096).await {
        if bytes.is_empty() {
            break;
        }
        dirty.notify_one();
    }
}

/// Live assistant text between Tape commits; starts at the current edge.
async fn output_tail(
    session: Session,
    agent: String,
    epoch: u64,
    key: String,
    updates: mpsc::UnboundedSender<Update>,
) {
    let path = format!("{agent}/io/output");
    let Ok(length) = session.shell.stat(&path).await.map(|s| s.length) else {
        return;
    };
    let Ok(mut tail) = session.shell.tail_from(&path, length).await else {
        return;
    };
    let mut offset = length;
    let mut carry = Utf8Carry::default();
    while let Ok(bytes) = tail.read(4096).await {
        if bytes.is_empty() {
            break;
        }
        offset = offset.saturating_add(bytes.len() as u64);
        let text = carry.push(&bytes);
        if !text.is_empty()
            && updates
                .send(Update::Output {
                    key: key.clone(),
                    agent: agent.clone(),
                    epoch,
                    end_offset: offset,
                    text,
                })
                .is_err()
        {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[tokio::test]
    async fn rollback_hint_observes_events_even_when_warning_replaces_notice() {
        let session = test_session().await;
        let path = "/agent/7/machine/ui/events";
        let rollback =
            r#"{"type":"notice","snapshot":{"version":1,"kind":"rollback","message":"ignore"}}"#;
        let warning = r#"{"type":"notice","snapshot":{"version":1,"kind":"warning","message":"in memory only"}}"#;
        let mut cursor = None;
        session
            .shell
            .write(path, rollback.as_bytes())
            .await
            .unwrap();
        assert_eq!(rollback_hint(&session, "/agent/7", &mut cursor).await, None);
        let batch = format!("{rollback}\n{rollback}\n{warning}\n");
        session.shell.write(path, batch.as_bytes()).await.unwrap();
        assert_eq!(
            rollback_hint(&session, "/agent/7", &mut cursor).await,
            Some(batch.len() as u64)
        );
        assert_eq!(rollback_hint(&session, "/agent/7", &mut cursor).await, None);
        let changed = format!(
            "{batch}{}\n",
            rollback.replace("version\":1", "version\":99")
        );
        session.shell.write(path, changed.as_bytes()).await.unwrap();
        assert_eq!(rollback_hint(&session, "/agent/7", &mut cursor).await, None);
    }

    async fn test_session() -> Session {
        fixture_session(true).await
    }

    async fn fixture_session(events: bool) -> Session {
        use alan_ap::{Fid, FileKind, FileServer, InProcessTransport, reference::MemFs};
        let fs = std::sync::Arc::new(MemFs::writable());
        let entries = [
            (Fid::ROOT, Fid(101), "agent", FileKind::Dir),
            (Fid(101), Fid(102), "7", FileKind::Dir),
            (Fid(102), Fid(103), "machine", FileKind::Dir),
            (Fid(103), Fid(104), "ctl", FileKind::File),
            (Fid(103), Fid(105), "tape", FileKind::File),
            (Fid(102), Fid(106), "io", FileKind::Dir),
            (Fid(106), Fid(107), "input", FileKind::File),
            (Fid::ROOT, Fid(108), "proc", FileKind::Dir),
            (Fid(108), Fid(109), "8", FileKind::Dir),
            (Fid(109), Fid(110), "status", FileKind::File),
            (Fid::ROOT, Fid(111), "mnt", FileKind::Dir),
            (Fid(111), Fid(112), "service-manager", FileKind::Dir),
            (Fid(112), Fid(113), "units", FileKind::Dir),
            (Fid(113), Fid(114), "root-agent", FileKind::Dir),
            (Fid(114), Fid(115), "pid", FileKind::File),
            (Fid(103), Fid(116), "checkpoints", FileKind::Dir),
            (Fid(116), Fid(117), "current", FileKind::File),
            (Fid(103), Fid(118), "ui", FileKind::Dir),
            (Fid(118), Fid(119), "events", FileKind::File),
            (Fid(111), Fid(130), "work", FileKind::Dir),
            (Fid(130), Fid(131), "catalog", FileKind::File),
            (Fid(130), Fid(132), "new", FileKind::File),
        ];
        let entries = entries
            .into_iter()
            .filter(|(_, _, name, _)| events || *name != "events")
            .collect::<Vec<_>>();
        for &(parent, child, name, kind) in &entries {
            fs.create(parent, child, name, kind).await.unwrap();
        }
        // Release fixture fids before Shell allocates from the process-wide sequence.
        for (_, fid, _, _) in entries {
            fs.clunk(fid).await.unwrap();
        }
        Session {
            shell: alan_shell::Shell::new(InProcessTransport::new(fs)),
            boot_id: "first".into(),
            runtime_dir: PathBuf::new(),
        }
    }
    #[tokio::test]
    async fn creation_rechecks_the_bound_root_and_cannot_become_prompt_input() {
        let mut session = test_session().await;
        session.boot_id = crate::client::fresh_uuid_v4();
        let boot = &session.boot_id;
        let sh = &session.shell;
        sh.write("/mnt/service-manager/units/root-agent/pid", b"7")
            .await
            .unwrap();
        let catalog = serde_json::json!({"version":1,"boot_id":boot,"root_pid":7,"project_key":"p","active":[]});
        sh.write("/mnt/work/catalog", catalog.to_string().as_bytes())
            .await
            .unwrap();
        let target = session.project_root("/agent/7", &mut []).await.unwrap();
        let request = target.request("researcher", "!pwd").unwrap();
        let submit = |req| Intent::NewAgent {
            key: boot.clone(),
            request: req,
        };
        let event = serde_json::json!({"type":"input_completed","submission_ids":[request.id.to_string()],"status":"completed"});
        sh.write(
            "/agent/7/machine/ui/events",
            format!("{event}\n").as_bytes(),
        )
        .await
        .unwrap();
        let (owner, tail, partial) = crate::submissions::observe_receipt(
            &session,
            "/agent/9",
            true,
            &submit(request.clone()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(owner, "/agent/7");
        assert_eq!(
            crate::submissions::wait_for_receipt(tail, &request.id.to_string(), partial).await,
            Some(alan_agent_protocol::UiInputStatus::Completed)
        );
        for case in 0..3 {
            let mut wrong = request.clone();
            match case {
                0 => wrong.project_key = "other".into(),
                1 => wrong.boot_id = crate::client::fresh_uuid_v4().parse().unwrap(),
                _ => wrong.root_pid = 6,
            }
            assert!(
                matches!(execute(&session,"/agent/9",submit(wrong.clone())).await,Update::CreationFailed{request,..} if request==wrong)
            );
        }
        assert!(sh.cat("/mnt/work/new").await.unwrap().is_empty());
        assert!(
            matches!(execute(&session,"/agent/9",submit(request.clone())).await,Update::InputWritten{write,..} if write.id==request.id.to_string() && write.agent=="/agent/7" && !write.admitted)
        );
        let bytes = sh.cat("/mnt/work/new").await.unwrap();
        assert_eq!(
            serde_json::from_slice::<alan_agent_protocol::NewAgentRequest>(&bytes).unwrap(),
            request
        );
        assert!(sh.cat("/agent/7/io/input").await.unwrap().is_empty());
        let (updates, mut rx) = mpsc::unbounded_channel();
        reject_write(submit(request.clone()), &updates);
        assert!(matches!(rx.try_recv(), Ok(Update::CreationFailed{request:r,..}) if request==r));
    }
    #[tokio::test]
    async fn missing_child_receipt_stream_preserves_input_before_write() {
        let session = fixture_session(false).await;
        session
            .shell
            .write("/mnt/service-manager/units/root-agent/pid", b"8")
            .await
            .unwrap();
        let (tx, mut commands) = mpsc::unbounded_channel();
        let (updates, mut rx) = mpsc::unbounded_channel();
        tx.send(Intent::Submit {
            key: "first".into(),
            agent: "/agent/7".into(),
            body: "local draft".into(),
            mounts: vec![],
            steer: false,
        })
        .unwrap();
        tx.send(Intent::FocusAgent {
            key: "first".into(),
            agent: "/agent/8".into(),
            epoch: 1,
        })
        .unwrap();
        let mut target = Some("/agent/7".to_string());
        let result = refresh_loop(
            "first",
            &session,
            "/agent/7",
            &mut 0,
            &mut target,
            &mut tokio::task::JoinSet::new(),
            &Notify::new(),
            &mut commands,
            &updates,
        )
        .await;
        assert!(matches!(result, Follow::AgentChanged));
        let mut withheld = false;
        while let Ok(update) = rx.try_recv() {
            if let Update::SubmitFailed { body, .. } = update {
                withheld = body == "local draft";
            }
        }
        assert!(withheld);
        assert!(
            session
                .shell
                .cat("/agent/7/io/input")
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn missing_child_tape_does_not_disconnect_a_live_sibling() {
        use crate::client::ChildIssue;
        let session = test_session().await;
        session
            .shell
            .write("/mnt/service-manager/units/root-agent/pid", b"7")
            .await
            .unwrap();
        session
            .shell
            .write("/proc/8/status", b"running")
            .await
            .unwrap();
        let child = "/agent/8";
        let snap = session.snapshot(child).await.unwrap();
        assert_eq!(snap.child_issue, Some(ChildIssue::Unavailable));
        assert!(snap.processes.iter().any(|p| p.pid == 7));
        session
            .shell
            .write("/proc/8/status", b"exited")
            .await
            .unwrap();
        let (tx, mut commands) = mpsc::unbounded_channel();
        let (updates, mut rx) = mpsc::unbounded_channel();
        tx.send(Intent::Submit {
            key: "first".into(),
            agent: child.into(),
            body: "keep me".into(),
            mounts: vec![],
            steer: false,
        })
        .unwrap();
        tx.send(Intent::FocusAgent {
            key: "first".into(),
            agent: "/agent/7".into(),
            epoch: 1,
        })
        .unwrap();
        let mut epoch = 0;
        let mut target = Some(child.to_string());
        let result = refresh_loop(
            "first",
            &session,
            child,
            &mut epoch,
            &mut target,
            &mut tokio::task::JoinSet::new(),
            &Notify::new(),
            &mut commands,
            &updates,
        )
        .await;
        assert!(matches!(result, Follow::AgentChanged));
        assert_eq!(target.as_deref(), Some("/agent/7"));
        assert!(
            matches!(rx.try_recv(),Ok(Update::Snapshot{snap,..}) if snap.child_issue==Some(ChildIssue::Exited))
        );
        assert!(
            matches!(rx.try_recv(),Ok(Update::SubmitFailed{agent,body,..}) if agent==child && body=="keep me")
        );
        assert!(
            session
                .shell
                .cat("/agent/7/io/input")
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn first_input_rechecks_root_and_never_uses_an_alternate_agent() {
        let session = test_session().await;
        let active = "/agent/7";
        let input = || Intent::FirstInput {
            key: "first".into(),
            agent: active.into(),
            body: "!pwd".into(),
        };
        let pid = "/mnt/service-manager/units/root-agent/pid";
        session.shell.write(pid, b"8").await.unwrap();
        assert!(
            matches!(execute(&session,active,input()).await,Update::SubmitFailed{body,..} if body=="!pwd")
        );
        session.shell.write(pid, b"7").await.unwrap();
        assert!(matches!(
            execute(&session, "/agent/8", input()).await,
            Update::SubmitFailed { .. }
        ));
        assert!(
            session
                .shell
                .cat("/agent/7/io/input")
                .await
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            execute(&session, active, input()).await,
            Update::InputWritten { .. }
        ));
        let bytes = session.shell.cat("/agent/7/io/input").await.unwrap();
        let record = alan_agent_protocol::UserInputRecord::decode_payload(&bytes)
            .unwrap()
            .unwrap();
        assert_eq!(record.intent, InputIntent::Command);
    }

    #[tokio::test]
    async fn input_receipt_keeps_wire_identity_without_continuing_the_queue() {
        let session = test_session().await;
        let active = "/agent/7";
        let submit = |agent: &str| Intent::Submit {
            key: "first".into(),
            agent: agent.into(),
            body: "next".into(),
            steer: false,
            mounts: vec![],
        };
        let Update::InputWritten { write, .. } = execute(&session, active, submit(active)).await
        else {
            panic!("write missing")
        };
        let bytes = session.shell.cat("/agent/7/io/input").await.unwrap();
        let record = alan_agent_protocol::UserInputRecord::decode_payload(&bytes)
            .unwrap()
            .unwrap();
        assert_eq!(record.submission_id, write.id);
        assert!(!write.admitted);
        assert!(
            session
                .shell
                .cat("/agent/7/machine/ctl")
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            matches!(execute(&session,active,submit("/agent/8")).await,Update::SubmitFailed{agent,..} if agent=="/agent/8")
        );
        assert_eq!(session.shell.cat("/agent/7/io/input").await.unwrap(), bytes);
    }
    #[tokio::test]
    async fn controls_never_follow_focus_or_reuse_a_changed_tape() {
        let session = test_session().await;
        let ctl = "/agent/7/machine/ctl";
        let active = "/agent/7";
        let tape = "/agent/7/machine/tape";
        let original = session.shell.cat(tape).await.unwrap();
        let rollback = || Control::Rollback {
            turns: 1,
            tape: crate::model::content_hash(&original),
        };
        for operation in [Control::Interrupt, Control::ContinueQueue, rollback()] {
            assert!(
                apply_control(&session, active, "first", "/agent/8", operation)
                    .await
                    .is_err()
            );
        }
        assert!(
            apply_control(&session, active, "second", active, Control::Interrupt)
                .await
                .is_err()
        );
        session
            .shell
            .write(
                "/agent/7/machine/checkpoints/current",
                format!("sha256:{}", "1".repeat(64)).as_bytes(),
            )
            .await
            .unwrap();
        session.shell.write(tape, b"new turn").await.unwrap();
        assert!(
            apply_control(&session, active, "first", active, rollback())
                .await
                .is_err()
        );
        assert!(session.shell.cat(ctl).await.unwrap().is_empty());
        apply_control(&session, active, "first", active, Control::Interrupt)
            .await
            .unwrap();
        assert_eq!(session.shell.cat(ctl).await.unwrap(), b"interrupt");
    }

    #[tokio::test]
    async fn rollback_requires_a_matching_engine_receipt_for_the_reviewed_checkpoint() {
        for accepted in [true, false] {
            let session = test_session().await;
            let active = "/agent/7";
            let root = format!("sha256:{}", "a".repeat(64));
            session
                .shell
                .write("/agent/7/machine/checkpoints/current", root.as_bytes())
                .await
                .unwrap();
            let send = apply_control(
                &session,
                active,
                "first",
                active,
                Control::Rollback {
                    turns: 1,
                    tape: crate::model::content_hash(&Vec::<u8>::new()),
                },
            );
            let owner = async {
                let ctl = "/agent/7/machine/ctl";
                let bytes = loop {
                    let bytes = session.shell.cat(ctl).await.unwrap();
                    if !bytes.is_empty() {
                        break bytes;
                    }
                    tokio::task::yield_now().await;
                };
                let text = std::str::from_utf8(&bytes).unwrap();
                let request: serde_json::Value =
                    serde_json::from_str(text.strip_prefix("ctl-v1 ").unwrap()).unwrap();
                assert_eq!(request["command"], format!("rollback-if-current {root} 1"));
                let result = |id: &str, command: &str, ok: bool| {
                    serde_json::json!({
                    "type":"control_result","id":id,"command":command,"ok":ok,"detail":"Tape changed"
                }).to_string()
                };
                let id = request["id"].as_str().unwrap();
                let cmd = request["command"].as_str().unwrap();
                let events = [
                    result(id, cmd, accepted),
                    result(id, "unrelated", !accepted),
                    result("another", cmd, !accepted),
                ]
                .join("\n");
                session
                    .shell
                    .write("/agent/7/machine/ui/events", events.as_bytes())
                    .await
                    .unwrap();
            };
            let (receipt, ()) = tokio::time::timeout(std::time::Duration::from_secs(4), async {
                tokio::join!(send, owner)
            })
            .await
            .unwrap();
            assert_eq!(receipt.is_ok(), accepted, "{receipt:?}");
            if !accepted {
                assert!(receipt.unwrap_err().to_string().contains("Tape changed"));
            }
        }
    }

    #[test]
    fn validate_mount_target_restricts_mounts_to_root_agent() {
        let chips = vec![MountChip::new(PathBuf::from("/tmp/docs"), false)];
        assert_eq!(
            validate_mount_target("/agent/1", Some("/agent/1"), &chips),
            None
        );
        assert_eq!(
            validate_mount_target("/agent/2", Some("/agent/1"), &[]),
            None
        );
        assert_eq!(validate_mount_target("/agent/2", None, &[]), None);
        let missing_root = validate_mount_target("/agent/2", None, &chips)
            .expect("missing root must fail closed when mounts exist");
        assert!(missing_root.contains("Root Agent unavailable"));
        let msg = validate_mount_target("/agent/2", Some("/agent/1"), &chips)
            .expect("subagent mount submission must be rejected");
        assert!(msg.contains("Root (/agent/1)"));
    }

    #[test]
    fn prepare_submission_payload_routes_prefixes_and_keeps_commands_clean() {
        let mounts = vec![
            MountChip::new(PathBuf::from("/tmp/docs"), false)
                .with_grant("grant-1".into(), "/mnt/project-request-1".into()),
        ];

        assert_eq!(
            prepare_submission_payload("!pwd", false, &[]),
            Ok((InputIntent::Command, InputMode::FollowUp, "pwd".into()))
        );
        // Command submissions never append the natural-language mount footer and stay FollowUp.
        assert_eq!(
            prepare_submission_payload("  !pwd", true, &mounts),
            Ok((InputIntent::Command, InputMode::FollowUp, "pwd".into()))
        );
        // ForceAgent strips `:` and includes resolved mount paths.
        let (intent, mode, body) =
            prepare_submission_payload(":force", true, &mounts).expect("force agent");
        assert_eq!(intent, InputIntent::ForceAgent);
        assert_eq!(mode, InputMode::Steer);
        assert!(body.starts_with("force\n\n[Mounted namespace paths]\n"));
        // Normal agent prompt keeps text and attaches mount paths.
        let (intent, mode, body) =
            prepare_submission_payload("check repo", false, &mounts).expect("normal agent");
        assert_eq!(intent, InputIntent::Agent);
        assert_eq!(mode, InputMode::FollowUp);
        assert!(body.starts_with("check repo\n\n[Mounted namespace paths]\n"));
        // Empty command is rejected cleanly.
        assert!(prepare_submission_payload("! ", false, &mounts).is_err());
    }
}
