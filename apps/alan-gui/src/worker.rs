//! Worker ↔ UI bridge.
//!
//! A dedicated thread owns a Tokio runtime and every aP session. The UI sends
//! [`Intent`]s and receives [`Update`]s; owner events are only invalidation
//! hints that trigger bounded re-reads, so a missed hint costs latency, never
//! correctness. Dropping the bridge (closing the App) detaches every session
//! without touching the instances themselves.

use std::collections::HashMap;
use std::time::Duration;

use alan_agent_protocol::InputMode;
use tokio::sync::{Notify, mpsc};

use crate::client::{Session, Snapshot, attach};
use crate::discovery::Candidate;
use crate::model::{FsEntry, FsPreview, Utf8Carry};

/// Debounce between an owner event and the re-read it triggers.
const COALESCE: Duration = Duration::from_millis(120);
/// Safety-net refresh while attached (activity timers, missed hints).
const HEARTBEAT: Duration = Duration::from_secs(4);

pub type Key = String;

#[derive(Debug)]
pub enum Intent {
    Attach(Candidate),
    Detach(Key),
    FocusAgent {
        key: Key,
        agent: String,
    },
    Browse {
        key: Key,
        path: String,
    },
    Preview {
        key: Key,
        path: String,
    },
    Rollback {
        key: Key,
        turns: usize,
    },
    Submit {
        key: Key,
        body: String,
        steer: bool,
    },
    Respond {
        key: Key,
        request_id: String,
        bytes: Vec<u8>,
    },
    Interrupt(Key),
}

#[derive(Debug)]
pub enum Update {
    Attaching(Key),
    Live {
        key: Key,
        agent: String,
    },
    Snapshot(Key, Box<Snapshot>),
    Output(Key, String),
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
}

pub struct Bridge {
    intents: mpsc::UnboundedSender<Intent>,
}

impl Bridge {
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
        let _ = self.intents.send(intent);
    }
}

type Commands = mpsc::UnboundedSender<Intent>;

async fn run(mut intents: mpsc::UnboundedReceiver<Intent>, updates: mpsc::UnboundedSender<Update>) {
    let mut sessions: HashMap<Key, (Commands, tokio::task::JoinHandle<()>)> = HashMap::new();
    while let Some(intent) = intents.recv().await {
        match intent {
            Intent::Attach(candidate) => {
                let key = candidate.status.boot_id.clone();
                if sessions.get(&key).is_some_and(|(_, h)| !h.is_finished()) {
                    continue;
                }
                let (tx, rx) = mpsc::unbounded_channel();
                let handle = tokio::spawn(instance(candidate, rx, updates.clone()));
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
                    Intent::Submit { key, .. }
                    | Intent::Respond { key, .. }
                    | Intent::FocusAgent { key, .. }
                    | Intent::Browse { key, .. }
                    | Intent::Preview { key, .. }
                    | Intent::Rollback { key, .. }
                    | Intent::Interrupt(key) => key.clone(),
                    _ => continue,
                };
                if let Some((tx, _)) = sessions.get(&key) {
                    let _ = tx.send(other);
                }
            }
        }
    }
    for (_, (_, handle)) in sessions {
        handle.abort();
    }
}

/// Supervises one attachment; reconnects only while the same boot is listed.
async fn instance(
    candidate: Candidate,
    mut commands: mpsc::UnboundedReceiver<Intent>,
    updates: mpsc::UnboundedSender<Update>,
) {
    let key = candidate.status.boot_id.clone();
    let _ = updates.send(Update::Attaching(key.clone()));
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
        let active = target_agent.clone().unwrap_or(root_agent);
        let reason = match follow(
            &key,
            &session,
            &active,
            &mut target_agent,
            &mut commands,
            &updates,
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

async fn follow(
    key: &str,
    session: &Session,
    agent: &str,
    next_agent: &mut Option<String>,
    commands: &mut mpsc::UnboundedReceiver<Intent>,
    updates: &mpsc::UnboundedSender<Update>,
) -> Follow {
    let _ = updates.send(Update::Live {
        key: key.to_string(),
        agent: agent.to_string(),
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
        key.to_string(),
        updates.clone(),
    )));
    let result = refresh_loop(key, session, agent, next_agent, &dirty, commands, updates).await;
    for tail in tails {
        tail.abort();
    }
    result
}

async fn refresh_loop(
    key: &str,
    session: &Session,
    agent: &str,
    next_agent: &mut Option<String>,
    dirty: &Notify,
    commands: &mut mpsc::UnboundedReceiver<Intent>,
    updates: &mpsc::UnboundedSender<Update>,
) -> Follow {
    let mut last: Option<Snapshot> = None;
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
        match session.snapshot(agent).await {
            Ok(snapshot) if last.as_ref() != Some(&snapshot) => {
                last = Some(snapshot.clone());
                let _ = updates.send(Update::Snapshot(key.to_string(), Box::new(snapshot)));
            }
            Ok(_) => {}
            Err(err) => return Follow::Lost(format!("{err:#}")),
        }
        tokio::select! {
            _ = dirty.notified() => {}
            _ = tokio::time::sleep(HEARTBEAT) => {}
            command = commands.recv() => {
                let Some(command) = command else {
                    return Follow::Lost("detached".into());
                };
                match command {
                    Intent::FocusAgent { agent: target, .. } => {
                        *next_agent = Some(target);
                        return Follow::AgentChanged;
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
                    other => {
                        let receipt = execute(session, agent, other).await;
                        let _ = updates.send(Update::Receipt {
                            key: key.to_string(),
                            message: receipt.0,
                            ok: receipt.1,
                        });
                    }
                }
            }
        }
    }
}

async fn execute(session: &Session, agent: &str, command: Intent) -> (String, bool) {
    let outcome = match &command {
        Intent::Submit { body, steer, .. } => {
            let mode = if *steer {
                InputMode::Steer
            } else {
                InputMode::FollowUp
            };
            session.submit(agent, body, mode).await.map(|_| "Sent")
        }
        Intent::Respond {
            request_id, bytes, ..
        } => session
            .respond(agent, request_id, bytes)
            .await
            .map(|_| "Answer delivered"),
        Intent::Rollback { turns, .. } => session
            .rollback(agent, *turns)
            .await
            .map(|_| "Rollback requested"),
        Intent::Interrupt(_) => session.interrupt(agent).await.map(|_| "Stop requested"),
        _ => Ok("Ignored"),
    };
    match outcome {
        Ok(message) => (message.to_string(), true),
        Err(err) => (format!("{err:#}"), false),
    }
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
    let mut carry = Utf8Carry::default();
    while let Ok(bytes) = tail.read(4096).await {
        if bytes.is_empty() {
            break;
        }
        let text = carry.push(&bytes);
        if !text.is_empty() && updates.send(Update::Output(key.clone(), text)).is_err() {
            break;
        }
    }
}
