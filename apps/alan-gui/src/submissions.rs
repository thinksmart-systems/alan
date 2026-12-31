//! Ephemeral hints for writes whose disposition has not yet reached the client.
//! Only the Machine queue can establish current admission. Tape replaces previews.
pub(crate) mod recovery;
use crate::{
    client::Snapshot,
    components::*,
    model::{MountChip, format_prompt_with_mounts, parse_submission_intent},
    state::{Link, Store},
};
use alan_ap::ErrorCode;
use nsh_core::prelude::*;

use alan_agent_protocol::{InputIntent, InputMode, UiEvent, UiInputStatus, UserInputRecord};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub target: String,
    pub effort: Option<alan_agent_protocol::ReasoningEffort>,
}

pub(crate) fn prepare_submission_payload(
    raw_body: &str,
    steer: bool,
    resolved_mounts: &[MountChip],
) -> Result<(InputIntent, InputMode, String), &'static str> {
    let (intent, parsed_body) = parse_submission_intent(raw_body)?;
    let mode = InputMode::for_send(intent, steer);
    let effective_body = if intent == InputIntent::Command {
        parsed_body
    } else {
        format_prompt_with_mounts(&parsed_body, resolved_mounts)
    };
    Ok((intent, mode, effective_body))
}

impl crate::client::Session {
    pub(crate) async fn submit_draft(
        &self,
        agent: &str,
        body: &str,
        steer: bool,
        mounts: &[MountChip],
        model: Option<Selection>,
    ) -> anyhow::Result<InputWrite> {
        let (intent, mode, payload) =
            prepare_submission_payload(body, steer, mounts).map_err(anyhow::Error::msg)?;
        let mut write = self.submit(agent, intent, &payload, mode, model).await?;
        write.remember_draft(body);
        Ok(write)
    }

    /// Submit one prompt or explicit command exactly as the terminal composer does.
    pub async fn submit(
        &self,
        agent: &str,
        intent: InputIntent,
        body: &str,
        mode: InputMode,
        model: Option<crate::submissions::Selection>,
    ) -> anyhow::Result<InputWrite> {
        let mut record = UserInputRecord::new(intent, mode, body);
        record.input_source = Some(alan_agent_protocol::InputSource::Desktop);
        if intent != InputIntent::Command
            && mode != InputMode::Steer
            && let Some(selection) = model
        {
            record.model_selection = Some(selection.target);
            record.reasoning_effort = selection.effort;
        }
        let payload = record.encode_payload()?;
        let result = self
            .shell
            .write(&format!("{agent}/io/input"), &payload)
            .await;
        let mut write = InputWrite::from_result(agent, record.submission_id, result)?;
        write.steer = mode == InputMode::Steer;
        Ok(write)
    }
}

/// GUI-local reference to a reviewed reply (boot, Agent, input). No transcript copy.
pub(crate) type ReplyKey = (crate::worker::Key, String, String);

#[derive(Clone, PartialEq)]
pub(crate) struct ChildReceipt {
    pub boot: String,
    pub agent: String,
    pub id: String,
    pub status: UiInputStatus,
}

impl ChildReceipt {
    pub fn label(&self) -> String {
        let label = match self.status {
            UiInputStatus::Completed => "completed",
            UiInputStatus::Cancelled => "cancelled",
            UiInputStatus::Failed => "failed",
        };
        format!("Message {label}")
    }
}

impl Store {
    pub(crate) fn completed_input(&self, (boot, agent, id): &ReplyKey) -> bool {
        self.receipts.with(|rs| {
            rs.iter().any(|r| {
                &r.boot == boot
                    && &r.agent == agent
                    && &r.id == id
                    && r.status == UiInputStatus::Completed
            })
        })
    }

    pub(crate) fn child_results(&self, boot: &str, agent: &str) -> Vec<String> {
        self.receipts.with(|items| {
            items
                .iter()
                .filter(|r| r.boot == boot && r.agent == agent)
                .take(1)
                .filter(|r| {
                    r.status != UiInputStatus::Completed
                        || self
                            .with_focused(|i| {
                                i.key() == boot
                                    && i.agent_path() == agent
                                    && i.snap.child_issue.is_some()
                            })
                            .unwrap_or(false)
                })
                .map(ChildReceipt::label)
                .collect()
        })
    }
}

pub fn completion(events: &[u8], id: &str) -> Option<UiInputStatus> {
    receipt(events, id).map(|(status, _)| status)
}

pub(crate) fn missed_steer(error: &str) -> bool {
    matches!(
        error,
        alan_agent_protocol::STEER_AFTER_TURN | alan_agent_protocol::STEER_WITHOUT_TURN
    )
}

fn receipt(events: &[u8], id: &str) -> Option<(UiInputStatus, bool)> {
    events.rsplit(|b| *b == b'\n').find_map(|line| {
        if let UiEvent::InputCompleted {
            submission_ids,
            status,
            error,
        } = serde_json::from_slice(line).ok()?
            && submission_ids.iter().any(|s| s == id)
        {
            // A failed *turn* may already have used the steer. Only the Host's
            // explicit single-input exclusions establish non-delivery.
            let missed = status == UiInputStatus::Failed
                && submission_ids.len() == 1
                && error.as_deref().is_some_and(missed_steer);
            return Some((status, missed));
        }
        None
    })
}

/// Open at the current edge before writing. Retain the same descriptor
/// even if a one-off child exits between worker refreshes.
pub async fn observe(
    session: &crate::client::Session,
    agent: &str,
) -> Result<alan_shell::Tail, ErrorCode> {
    let path = format!("{agent}/machine/ui/events");
    let offset = session.shell.stat(&path).await?.length;
    session.shell.tail_from(&path, offset).await
}

/// Pin the event stream before submitting. Work commands target Root even
/// when the current view has switched to another Agent.
pub(crate) async fn observe_receipt(
    session: &crate::client::Session,
    focused: &str,
    child: bool,
    intent: &crate::worker::Intent,
) -> anyhow::Result<Option<(String, alan_shell::Tail, bool)>> {
    use crate::worker::Intent;
    let (key, boot, pid) = match intent {
        Intent::Submit {
            key, agent, steer, ..
        } if child || *steer => {
            anyhow::ensure!(key == &session.boot_id && agent == focused, "Agent changed");
            return Ok(Some((agent.clone(), observe(session, agent).await?, false)));
        }
        // A peer may have been launched elsewhere. Pin its completion before
        // answering. An unavailable preview must not block the reviewed write.
        Intent::Respond {
            key,
            agent,
            follow: Some(_),
            ..
        } if key == &session.boot_id => {
            return Ok(observe(session, agent)
                .await
                .ok()
                .map(|t| (agent.clone(), t, false)));
        }
        Intent::SubmitScoped { key, agent, .. } => {
            anyhow::ensure!(key == &session.boot_id, "Host changed");
            let valid_target = agent == "/agent/root"
                || agent
                    .strip_prefix("/agent/")
                    .is_some_and(|pid| pid.parse::<u64>().is_ok());
            anyhow::ensure!(valid_target, "Target agent unavailable");
            return Ok(Some((agent.clone(), observe(session, agent).await?, false)));
        }
        Intent::NewAgent { key, request } => (key, request.boot_id, request.root_pid),
        Intent::Keep { key, request } => (key, request.boot_id, request.root_pid),
        Intent::Resume { key, request } => (key, request.boot_id, request.root_pid),
        _ => return Ok(None),
    };
    let root = session.root_agent().await?;
    anyhow::ensure!(
        key == &session.boot_id && *key == boot.to_string() && root == format!("/agent/{pid}"),
        "Root changed"
    );
    // A retried creation may have completed before this observer opened.
    let path = format!("{root}/machine/ui/events");
    let offset = session
        .shell
        .stat(&path)
        .await?
        .length
        .saturating_sub(64 * 1024 + 1);
    Ok(Some((
        root,
        session.shell.tail_from(&path, offset).await?,
        offset != 0,
    )))
}

pub async fn wait_for_input(events: alan_shell::Tail, id: &str) -> Option<UiInputStatus> {
    wait_for_receipt(events, id, false)
        .await
        .map(|(status, _)| status)
}

pub(crate) async fn wait_for_receipt(
    mut events: alan_shell::Tail,
    id: &str,
    partial: bool,
) -> Option<(UiInputStatus, bool)> {
    let mut buffer = Vec::new();
    // Never parse a matching-looking suffix from a truncated record.
    let mut oversized = partial;
    let result = 'stream: loop {
        let Ok(bytes) = events.read(4096).await else {
            break None;
        };
        if bytes.is_empty() {
            break None;
        }
        for chunk in bytes.split_inclusive(|c| *c == b'\n') {
            oversized |= buffer.len() + chunk.len() > 64 * 1024;
            if !oversized {
                buffer.extend_from_slice(chunk);
            }
            if chunk.ends_with(b"\n") {
                if !oversized && let Some(status) = receipt(&buffer, id) {
                    break 'stream Some(status);
                }
                oversized = false;
                buffer.clear();
            }
        }
    };
    let _ = events.close().await;
    result
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputWrite {
    pub agent: String,
    pub id: String,
    pub preview: String,
    // The full draft and reviewed data stay in the bounded local history only.
    pub(crate) observation_digest: Option<[u8; 32]>,
    pub uncertain: bool,
    pub admitted: bool,
    pub steer: bool,
    pub creation: Option<Box<alan_agent_protocol::NewAgentRequest>>,
}

impl InputWrite {
    fn remember_draft(&mut self, body: &str) {
        use sha2::{Digest, Sha256};
        self.preview = crate::state::preview(body, 80);
        self.observation_digest = body
            .contains(alan_agent_protocol::FROZEN_REFERENCES_HEADER)
            .then(|| Sha256::digest(body.as_bytes()).into());
    }

    pub(crate) fn label(&self, snap: &Snapshot) -> &'static str {
        if self.uncertain {
            "Delivery uncertain"
        } else if !self.admitted {
            "Sending…"
        } else if snap.queue.active_submission_ids.contains(&self.id) {
            "In progress"
        } else {
            self.pending_label(snap)
        }
    }

    fn pending_label(&self, snap: &Snapshot) -> &'static str {
        if running(snap) {
            if self.steer {
                "Steer"
            } else {
                "Follow up · Queued"
            }
        } else {
            "Queued"
        }
    }

    pub(crate) fn from_result(
        agent: &str,
        id: String,
        result: Result<(), ErrorCode>,
    ) -> anyhow::Result<Self> {
        // A lost commit acknowledgement is indistinguishable from an I/O failure.
        let uncertain = match result {
            Ok(()) => false,
            Err(ErrorCode::Io) => true,
            Err(e) => anyhow::bail!("Input rejected · {id} · {e}"),
        };
        Ok(Self {
            agent: agent.to_owned(),
            id,
            preview: String::new(),
            observation_digest: None,
            uncertain,
            admitted: false,
            steer: false,
            creation: None,
        })
    }
}

pub(crate) fn reconcile(writes: &mut Vec<InputWrite>, snap: &Snapshot) {
    let q = &snap.queue;
    writes.retain_mut(|w| {
        if w.agent != snap.agent {
            return true;
        }
        if snap.tape_inputs.contains(&w.id) {
            return false;
        }
        if q.known && q.is_valid() {
            if q.uncertain_submission_ids.contains(&w.id) {
                w.uncertain = true;
                w.admitted = false;
            } else if q.pending_submission_ids.contains(&w.id)
                || q.active_submission_ids.contains(&w.id)
            {
                w.admitted = true;
                w.creation = None;
                w.uncertain = false;
            } else if w.admitted {
                // No longer in the queue. This does not establish completion.
                return false;
            }
        }
        true
    });
}

#[cfg(test)]
fn rows(snap: &Snapshot, writes: &[InputWrite], live: bool) -> Vec<String> {
    let q = &snap.queue;
    let known = live && q.known && q.is_valid();
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if known {
        for (label, ids) in [
            ("Uncertain", &q.uncertain_submission_ids),
            ("Active", &q.active_submission_ids),
            ("Queued", &q.pending_submission_ids),
        ] {
            for id in ids {
                if seen.insert(id) {
                    let write = writes.iter().find(|w| w.agent == snap.agent && &w.id == id);
                    let label = if label == "Queued" {
                        write.map_or(label, |w| w.pending_label(snap))
                    } else {
                        label
                    };
                    let text = write
                        .map(|w| format!(" · {}", w.preview))
                        .unwrap_or_default();
                    out.push(format!("{label} · {id}{text}"));
                }
            }
        }
    }
    for w in writes
        .iter()
        .filter(|w| w.agent == snap.agent && !seen.contains(&w.id))
    {
        let label = if w.uncertain {
            "Write uncertain"
        } else if w.admitted {
            "Status unavailable"
        } else {
            "Admission unconfirmed"
        };
        out.push(format!("{label} · {} · {}", w.id, w.preview));
    }
    if !known {
        out.insert(0, "Queue unavailable".into());
    }
    out
}

fn running(snap: &Snapshot) -> bool {
    snap.activity == crate::model::Activity::Running || !snap.queue.active_submission_ids.is_empty()
}

fn fresh(i: &crate::state::Instance) -> bool {
    i.snap_current()
        && i.link == Link::Live
        && i.snap.queue.known
        && i.snap.queue.is_valid()
        && i.snap
            .observed
            .is_some_and(|at| at.elapsed() <= crate::worker::HEARTBEAT * 3)
}

fn settled(i: &crate::state::Instance) -> bool {
    fresh(i) && i.snap.queue.paused && !running(&i.snap)
}

impl Store {
    pub fn discard_queue(&self) {
        let Some(i) = self.visible_agent().filter(settled) else {
            self.toast.set(Some((
                "Wait for a paused queue with no active turn.".into(),
                false,
            )));
            return;
        };
        let store = *self;
        let (boot, agent, revision) = (i.key().to_owned(), i.agent_path(), i.snap.queue.revision);
        self.request_confirm(
            "Discard all queued messages?",
            "All pending input for this Agent will be removed.",
            "Discard all",
            move || {
                if store.visible_agent().filter(settled).is_some_and(|v| {
                    v.key() == boot && v.agent_path() == agent && v.snap.queue.revision == revision
                }) {
                    store.focused_control(|_| crate::worker::Control::DiscardQueue);
                } else {
                    store
                        .toast
                        .set(Some(("Queue changed. Review it again.".into(), false)));
                }
            },
        );
    }
}

fn summary(snap: &Snapshot, writes: &[InputWrite], live: bool) -> String {
    let q = &snap.queue;
    let mine = || writes.iter().filter(|w| w.agent == snap.agent);
    if mine().any(|w| w.uncertain) || live && !q.uncertain_submission_ids.is_empty() {
        return "Delivery uncertain · Check details".into();
    }
    if !live {
        return if mine().next().is_some() || q.paused {
            "Queue unavailable"
        } else {
            ""
        }
        .into();
    }
    let active = running(snap);
    let waiting = q
        .pending_submission_ids
        .iter()
        .filter(|id| !active || !mine().any(|w| w.steer && w.id == **id))
        .count();
    let mut text = if active { "Running" } else { "" }.to_owned();
    // Deferred runtime work isn't a paused user input queue.
    if q.paused {
        if active {
            text.push_str(" · ");
        }
        text.push_str("Queue paused");
    }
    if waiting > 0 {
        if !text.is_empty() {
            text.push_str(" · ");
        }
        text.push_str(&format!("{waiting} waiting"));
    }
    text
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct QueueItem {
    boot: String,
    agent: String,
    id: String,
    badge: String,
    preview: String,
    recallable: bool,
}

fn queue_items(boot: &str, snap: &Snapshot, writes: &[InputWrite], live: bool) -> Vec<QueueItem> {
    let q = &snap.queue;
    let known = live && q.known && q.is_valid();
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut queued_index = 0usize;
    if known {
        for (kind, ids) in [
            ("Uncertain", &q.uncertain_submission_ids),
            ("Active", &q.active_submission_ids),
            ("Queued", &q.pending_submission_ids),
        ] {
            for id in ids {
                if seen.insert(id) {
                    let write = writes.iter().find(|w| w.agent == snap.agent && &w.id == id);
                    let badge = match kind {
                        "Queued" => {
                            if write.is_some_and(|w| w.steer) {
                                "Steer".to_string()
                            } else {
                                queued_index += 1;
                                format!("#{queued_index}")
                            }
                        }
                        other => other.to_string(),
                    };
                    let preview = write
                        .map(|w| w.preview.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| match kind {
                            "Active" => "Active turn".into(),
                            "Uncertain" => "Delivery uncertain".into(),
                            _ => "Queued follow-up".into(),
                        });
                    let recallable =
                        kind != "Active" && write.is_some_and(|w| !w.preview.trim().is_empty());
                    out.push(QueueItem {
                        boot: boot.into(),
                        agent: snap.agent.clone(),
                        id: id.clone(),
                        badge,
                        preview,
                        recallable,
                    });
                }
            }
        }
    }
    for w in writes
        .iter()
        .filter(|w| w.agent == snap.agent && seen.insert(&w.id))
    {
        let badge = if w.uncertain {
            "Uncertain".into()
        } else if w.steer {
            "Steer".into()
        } else {
            queued_index += 1;
            format!("#{queued_index}")
        };
        let preview = if w.preview.trim().is_empty() {
            "Sending…".into()
        } else {
            w.preview.trim().to_string()
        };
        out.push(QueueItem {
            boot: boot.into(),
            agent: snap.agent.clone(),
            id: w.id.clone(),
            badge,
            preview,
            recallable: !w.preview.trim().is_empty(),
        });
    }
    out
}

fn recall_item(store: Store, item: &QueueItem) -> bool {
    let write = store.with_focused_untracked(|i| {
        if !item.recallable
            || i.key() != item.boot
            || !i.snap_current()
            || i.snap.agent != item.agent
            || i.snap.queue.active_submission_ids.contains(&item.id)
        {
            return None;
        }
        i.writes
            .iter()
            .find(|w| w.id == item.id && w.agent == item.agent)
            .map(|w| (w.preview.clone(), w.observation_digest))
    });
    let Some(Some((preview, digest))) = write else {
        store
            .toast
            .set(Some(("Queue changed. Review it again.".into(), false)));
        return false;
    };
    recall_to_draft(store, &preview, digest)
}

fn recall_to_draft(store: Store, preview: &str, digest: Option<[u8; 32]>) -> bool {
    let trimmed = preview.trim();
    if trimmed.is_empty() {
        return false;
    }
    let scope = untracked(|| crate::canvas::live_scope_key(store));
    if store.draft.with_untracked(|d| !d.trim().is_empty())
        || !store.mount_chips.with_untracked(Vec::is_empty)
        || store.composer_chips.with_untracked(|c| c.has_any(&scope))
    {
        store.toast.set(Some((
            "Clear the draft and attachments before recalling a queued prompt.".into(),
            false,
        )));
        return false;
    }
    if let Some(digest) = digest {
        if !store.recall_queued_observation(&scope, digest) {
            store.toast.set(Some((
                "Original references unavailable. Select them again or reuse them from chat history.".into(),
                false,
            )));
            return false;
        }
    } else {
        store.draft.set(trimmed.to_string());
    }
    true
}

/// True when there are queued/pending/uncertain submissions for Zone 0.
pub(crate) fn has_shelf_queue(store: Store) -> bool {
    store
        .with_focused(|i| !summary(&i.snap, &i.writes, fresh(i)).is_empty())
        .unwrap_or(false)
}

/// Clean interactive Queue section for the Unified Activity Shelf (no outer card border).
pub(crate) fn queue_shelf_section(store: Store) -> View {
    let label = computed(move || {
        store
            .with_focused(|i| summary(&i.snap, &i.writes, fresh(i)))
            .unwrap_or_default()
    });
    let ready = move || store.with_focused(settled).unwrap_or(false);
    let expanded = signal(false);
    let items = move || {
        store
            .with_focused(|i| queue_items(i.key(), &i.snap, &i.writes, fresh(i)))
            .unwrap_or_default()
    };
    column()
        .gap(px(4.))
        .px(px(10.))
        .py(px(6.))
        .child(
            row()
                .gap(px(6.))
                .flex_wrap()
                .items_center()
                .child(view().flex_1())
                .child(when(
                    move || !label.get().is_empty(),
                    move || {
                        row()
                            .h(px(24.))
                            .gap(px(4.))
                            .px(px(6.))
                            .rounded(px(R_SM))
                            .hover(|s| s.bg(ink::hover()))
                            .cursor_pointer()
                            .tooltip(crate::desktop::hint("Queue details"))
                            .on_press(move || expanded.update(|v| *v = !*v))
                            .child(small(move || label.get()))
                            .child(dropdown_chevron(true))
                    },
                )),
        )
        .child(when(
            move || expanded.get() && !label.get().is_empty(),
            move || {
                scroll()
                    .max_h(px(112.))
                    .child(column().gap(px(4.)).child(each(
                        items,
                        |item: &QueueItem| (item.boot.clone(), item.agent.clone(), item.id.clone()),
                        move |item, _| {
                            row()
                                .gap(px(6.))
                                .h(px(24.))
                                .px(px(6.))
                                .rounded(px(R_SM))
                                .bg(ink::well)
                                .items_center()
                                .child(tag(move || item.get().badge))
                                .child(small(move || item.get().preview).truncate().flex_1())
                                .child(when(
                                    move || item.get().recallable,
                                    move || {
                                        button_sized(
                                            "Recall",
                                            Tone::Quiet,
                                            BtnSize::Xs,
                                            move || {
                                                recall_item(store, &item.get_untracked());
                                            },
                                        )
                                    },
                                ))
                        },
                    )))
            },
        ))
        .child(when(ready, move || {
            row()
                .gap(px(8.))
                .items_center()
                .child(view().flex_1())
                .child(when(
                    move || {
                        store
                            .with_focused(|i| {
                                !i.snap.queue.pending_submission_ids.is_empty()
                                    || !i.snap.queue.uncertain_submission_ids.is_empty()
                            })
                            .unwrap_or(false)
                    },
                    move || {
                        button_sized("Discard all…", Tone::Quiet, BtnSize::Sm, move || {
                            store.discard_queue()
                        })
                    },
                ))
                .child(when(
                    move || {
                        store
                            .with_focused(|i| i.snap.queue.uncertain_submission_ids.is_empty())
                            .unwrap_or(false)
                    },
                    move || {
                        if let Some(parts) = nsh_ui_sdk::use_part::<nsh_ui_sdk::ButtonParts>(
                            crate::agent_bridge::ids::COMPOSER_CONTINUE_QUEUE,
                        ) {
                            parts.bind_trigger_with_presence(button_sized_view(
                                "Resume queue",
                                Tone::Primary,
                                BtnSize::Sm,
                            ))
                        } else {
                            button_sized("Resume queue", Tone::Primary, BtnSize::Sm, move || {
                                store.continue_queue()
                            })
                        }
                    },
                ))
        }))
}

#[test]
fn only_unconsumed_steering_is_recoverable() {
    let result = |ids: Vec<String>, reason: &str| {
        let event = UiEvent::InputCompleted {
            submission_ids: ids,
            status: UiInputStatus::Failed,
            error: Some(reason.into()),
        };
        receipt(&serde_json::to_vec(&event).unwrap(), "mine").map(|(_, missed)| missed)
    };
    let late = alan_agent_protocol::STEER_AFTER_TURN;
    assert_eq!(result(vec!["mine".into()], late), Some(true));
    assert_eq!(result(vec!["other".into()], late), None);
    assert_eq!(
        result(vec!["mine".into(), "turn".into()], late),
        Some(false)
    );
    assert_eq!(result(vec!["mine".into()], "turn failed"), Some(false));
}

#[cfg(test)]
mod recall_tests;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deferred_runtime_actions_do_not_require_queue_intervention() {
        let mut snap = Snapshot::default();
        snap.queue.deferred = true;
        snap.activity = crate::model::Activity::Idle;
        assert_eq!(summary(&snap, &[], true), "");
        snap.activity = crate::model::Activity::Running;
        assert_eq!(summary(&snap, &[], true), "Running");
    }

    #[test]
    fn only_matching_owner_evidence_replaces_a_write_hint() {
        let mut writes = vec![InputWrite::from_result("/agent/1", "job".into(), Ok(())).unwrap()];
        let mut snap = Snapshot {
            agent: "/agent/1".into(),
            ..Default::default()
        };
        assert!(
            rows(&snap, &writes, true)
                .join(" ")
                .contains("Admission unconfirmed · job")
        );
        snap.queue.known = true;
        snap.queue.revision = 1;
        snap.queue.pending_submission_ids.push("job".into());
        snap.queue.paused = true;
        snap.agent = "/agent/2".into();
        reconcile(&mut writes, &snap);
        assert!(!writes[0].admitted);
        snap.agent = "/agent/1".into();
        reconcile(&mut writes, &snap);
        assert!(writes[0].admitted);
        snap.queue.active_submission_ids.push("current".into());
        assert_eq!(
            summary(&snap, &writes, true),
            "Running · Queue paused · 1 waiting"
        );
        assert_eq!(writes[0].label(&snap), "Follow up · Queued");
        writes[0].steer = true;
        assert_eq!(writes[0].label(&snap), "Steer");
        assert_eq!(summary(&snap, &writes, true), "Running · Queue paused");
        assert!(rows(&snap, &writes, true).join(" ").contains("Steer · job"));
        snap.queue.active_submission_ids.clear();
        assert_eq!(summary(&snap, &writes, true), "Queue paused · 1 waiting");
        assert_eq!(writes[0].label(&snap), "Queued");
        let labels = rows(&snap, &writes, true).join(" ");
        assert!(labels.contains("Queued · job"));
        assert_eq!(labels.matches("job").count(), 1);
        assert!(!rows(&snap, &writes, false).join(" ").contains("Queued"));
        snap.queue.active_submission_ids = std::mem::take(&mut snap.queue.pending_submission_ids);
        snap.queue.paused = false;
        let (_, ids) = crate::model::tape_with_ids(
            br#"{"role":"user","kind":"message","content":"ok","submission_id":"job"}"#,
            1,
        );
        snap.tape_inputs = ids;
        reconcile(&mut writes, &snap);
        assert!(writes.is_empty());
        assert_eq!(rows(&snap, &[], true), ["Active · job"]);
    }

    #[test]
    fn queue_items_omit_raw_uuids_and_recall_populates_empty_draft() {
        let mut w1 = InputWrite::from_result("/agent/1", "uuid-secret-111".into(), Ok(())).unwrap();
        w1.preview = "Add unit tests".into();
        let mut w2 = InputWrite::from_result("/agent/1", "uuid-secret-222".into(), Ok(())).unwrap();
        w2.preview = "Switch to dark mode".into();
        w2.steer = true;
        let mut snap = Snapshot {
            agent: "/agent/1".into(),
            ..Default::default()
        };
        snap.queue.known = true;
        snap.queue.revision = 1;
        snap.queue.pending_submission_ids =
            vec!["uuid-secret-111".into(), "uuid-secret-222".into()];

        let items = queue_items("boot", &snap, &[w1, w2], true);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].badge, "#1");
        assert_eq!(items[0].preview, "Add unit tests");
        assert!(items[0].recallable);
        assert_eq!(items[1].badge, "Steer");
        assert_eq!(items[1].preview, "Switch to dark mode");
        assert!(!items.iter().any(|it| it.preview.contains("uuid-secret")));

        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            assert!(recall_to_draft(store, "Add unit tests", None));
            assert_eq!(store.draft.get_untracked(), "Add unit tests");
            // Never clobbers a non-empty draft.
            assert!(!recall_to_draft(store, "Other prompt", None));
            assert_eq!(store.draft.get_untracked(), "Add unit tests");
            store.draft.set(String::new());
            let scope = crate::canvas::live_scope_key(store);
            store.composer_chips.update(|c| {
                c.add_reference(&scope, "@/mnt/draft".into(), String::new());
            });
            assert!(!recall_to_draft(store, "Unrelated request", None));
            assert!(store.composer_chips.with(|c| c.has_any(&scope)));
            store.composer_chips.update(|c| c.remove_scope(&scope));
            store.add_mount_chip("/tmp/example".into(), false);
            assert!(!recall_to_draft(store, "Unrelated request", None));
            assert!(store.draft.get().is_empty());
            assert_eq!(store.mount_chips.with(Vec::len), 1);
        });
    }

    #[tokio::test]
    async fn a_held_child_stream_correlates_split_records_after_unlink() {
        use alan_ap::{Fid, FileKind, FileServer, InProcessTransport, reference::MemFs};
        use std::sync::Arc;
        let fs = Arc::new(MemFs::writable());
        fs.create(Fid::ROOT, Fid::new(99201), "events", FileKind::File)
            .await
            .unwrap();
        fs.clunk(Fid::new(99201)).await.unwrap();
        let shell = alan_shell::Shell::new(InProcessTransport::new(fs.clone()));
        let other =
            r#"{"type":"input_completed","submission_ids":["different"],"status":"completed"}"#;
        let mine = r#"{"type":"input_completed","submission_ids":["mine"],"status":"cancelled"}"#;
        let data = format!("{}\n{other}\n{mine}\n", "x".repeat(4096 * 17 - 100));
        shell.write("/events", data.as_bytes()).await.unwrap();
        let tail = shell.tail("/events").await.unwrap();
        fs.walk(Fid::ROOT, Fid::new(99202), &["events".into()])
            .await
            .unwrap();
        fs.remove(Fid::new(99202)).await.unwrap();
        assert!(shell.cat("/events").await.is_err());
        assert_eq!(
            wait_for_input(tail, "mine").await,
            Some(UiInputStatus::Cancelled)
        );
    }

    #[test]
    fn lost_acknowledgement_is_not_a_rejection() {
        let pending = InputWrite::from_result("a", "id".into(), Err(ErrorCode::Io)).unwrap();
        assert!(pending.uncertain);
        assert!(InputWrite::from_result("a", "id".into(), Err(ErrorCode::NoAccess)).is_err());
        let mut writes = vec![pending];
        let mut snap = Snapshot {
            agent: "a".into(),
            ..Default::default()
        };
        snap.queue.known = true;
        snap.queue.revision = 4;
        reconcile(&mut writes, &snap);
        assert_eq!(writes.len(), 1);
        snap.queue.uncertain_submission_ids.push("id".into());
        assert_eq!(rows(&snap, &[], true), ["Uncertain · id"]);
    }

    #[test]
    fn queue_items_keep_unique_submission_ids_for_identical_badges_and_previews() {
        let mut s1 = InputWrite::from_result("/agent/1", "steer-1".into(), Ok(())).unwrap();
        s1.preview = "Focus on tests".into();
        s1.steer = true;
        let mut s2 = InputWrite::from_result("/agent/1", "steer-2".into(), Ok(())).unwrap();
        s2.preview = "Focus on tests".into();
        s2.steer = true;

        let mut snap = Snapshot {
            agent: "/agent/1".into(),
            ..Default::default()
        };
        snap.queue.known = true;
        snap.queue.revision = 2;
        snap.queue.uncertain_submission_ids = vec!["uncertain-1".into(), "uncertain-2".into()];
        snap.queue.pending_submission_ids = vec!["steer-1".into(), "steer-2".into()];

        let items = queue_items("boot", &snap, &[s1, s2], true);
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].badge, "Uncertain");
        assert_eq!(items[0].preview, "Delivery uncertain");
        assert_eq!(items[1].badge, "Uncertain");
        assert_eq!(items[1].preview, "Delivery uncertain");
        assert_eq!(items[2].badge, "Steer");
        assert_eq!(items[2].preview, "Focus on tests");
        assert_eq!(items[3].badge, "Steer");
        assert_eq!(items[3].preview, "Focus on tests");

        let keys: std::collections::HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(keys.len(), 4, "every queue row must have a unique key");
    }
}
