//! Ephemeral hints for writes whose disposition has not yet reached the client.
//! Only the Machine queue can establish current admission. Tape replaces previews.
use crate::{
    client::Snapshot,
    components::*,
    state::{Link, Store},
};
use alan_ap::ErrorCode;
use nsh_core::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputWrite {
    pub agent: String,
    pub id: String,
    pub preview: String,
    pub uncertain: bool,
    pub admitted: bool,
    pub creation: Option<Box<alan_agent_protocol::NewAgentRequest>>,
}

impl InputWrite {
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
            uncertain,
            admitted: false,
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

fn rows(snap: &Snapshot, writes: &[InputWrite], live: bool) -> Vec<String> {
    let q = &snap.queue;
    let known = live && q.known && q.is_valid();
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if known {
        if q.paused {
            out.push(format!(
                "Paused · {} queued · Continue to resume · Terminal /discard removes queued work",
                q.pending_submission_ids.len()
            ));
        }
        if q.deferred {
            out.push("Queue deferred".into());
        }
        for (label, ids) in [
            ("Uncertain", &q.uncertain_submission_ids),
            ("Active", &q.active_submission_ids),
            ("Queued", &q.pending_submission_ids),
        ] {
            for id in ids {
                if seen.insert(id) {
                    let text = writes
                        .iter()
                        .find(|w| w.agent == snap.agent && &w.id == id)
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

pub(crate) fn status(store: Store) -> impl IntoElement {
    let entries = move || {
        store
            .focused()
            .filter(|i| i.snap_current())
            .map(|i| {
                rows(
                    &i.snap,
                    &i.writes,
                    i.link == Link::Live
                        && i.snap
                            .observed
                            .is_some_and(|at| at.elapsed() <= crate::worker::HEARTBEAT * 3),
                )
            })
            .unwrap_or_default()
    };
    when(
        move || !entries().is_empty(),
        move || {
            scroll()
                .h(move || px((entries().len().min(4) * 21 + 6) as f32))
                .child(mono_small(move || entries().join("\n")))
        },
    )
}
#[cfg(test)]
mod tests {
    use super::*;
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
        let labels = rows(&snap, &writes, true).join(" ");
        assert!(labels.contains("Paused · 1 queued"));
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
}
