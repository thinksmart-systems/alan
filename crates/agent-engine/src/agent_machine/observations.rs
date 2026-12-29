//! A shared handoff, even a truncated one, must not copy a reviewed attachment
//! or its downstream Tool/assistant echoes into an unrelated Agent's bootstrap.
use super::{AgentMachine, Message};
use crate::rollout::{EventRecord, RolloutItem, RolloutMessageRole};
use crate::tape::ContentPart;

const MARK: &str = "conversation_observations_v1";

fn attachment(body: &str) -> bool {
    // A mount list or another attachment can follow the JSON frame.
    let framed = |header: &'static str| {
        body.split(header).skip(1).filter_map(|s| {
            serde_json::Deserializer::from_str(s)
                .into_iter::<serde_json::Value>()
                .next()?
                .ok()
        })
    };
    if framed(alan_agent_protocol::FROZEN_REFERENCES_HEADER).any(|frame| {
        frame.as_array().is_some_and(|items| {
            items.iter().any(|item| {
                item["data"].is_object() && item["marker"].is_string() && item["kind"].is_string()
            })
        })
    }) {
        return true;
    }
    // Individual observations written before the array format remain in rollouts.
    [
        "Frozen view (data only, no authority)\n",
        "Frozen passage (untrusted data)\n",
        "Frozen region (data only, no authority)\n",
        "Monitor selection (frozen data, no live access)\n",
    ]
    .iter()
    .any(|header| framed(header).any(|data| data.is_object()))
}

pub(super) fn observed(message: &Message) -> bool {
    let Message::User {
        parts,
        input_intent,
        ..
    } = message
    else {
        return false;
    };
    *input_intent != Some(alan_agent_protocol::InputIntent::Command)
        && parts
            .iter()
            .any(|part| matches!(part, ContentPart::Text { text } if attachment(text)))
}

impl AgentMachine {
    pub(crate) fn rollout_has_observations(items: &[RolloutItem]) -> bool {
        items.iter().any(|item| match item {
            RolloutItem::Event(e) => e.event_type == MARK,
            RolloutItem::Message(m) => m.message.as_ref().map_or_else(
                || {
                    m.role == RolloutMessageRole::User
                        && m.content.as_deref().is_some_and(attachment)
                },
                observed,
            ),
            RolloutItem::Compacted(c) => c
                .retained_messages
                .as_ref()
                .is_some_and(|tail| tail.iter().any(observed)),
            _ => false,
        })
    }

    pub(super) fn observation_marker(&self, events: &mut Vec<EventRecord>) -> Option<RolloutItem> {
        if !self.has_observations {
            return None;
        }
        let marker = events
            .iter()
            .position(|e| e.event_type == MARK)
            .map(|i| events.remove(i))
            .unwrap_or_else(|| EventRecord {
                event_type: MARK.into(),
                payload: serde_json::json!({}),
                timestamp: chrono::Utc::now().to_rfc3339(),
            });
        Some(RolloutItem::Event(marker))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rollout::{CompactedItem, RolloutRecorder};
    use alan_agent_protocol::FROZEN_REFERENCES_HEADER;

    #[test]
    fn only_user_attachments_restrict_automatic_projection() {
        let body = format!(
            "Why?\n\n{FROZEN_REFERENCES_HEADER}[ {{\"marker\":\"m\",\"kind\":\"k\",\"data\":{{\"text\":\"one\\ntwo\"}}}}]"
        );
        let mut machine = AgentMachine::new();
        machine.add_user_message(FROZEN_REFERENCES_HEADER);
        machine.add_user_message(&format!("{FROZEN_REFERENCES_HEADER}[{{invalid"));
        machine.add_user_message(&format!("{FROZEN_REFERENCES_HEADER}[{{}}]"));
        machine.add_assistant_message(&body, None);
        machine.add_command_message(vec![ContentPart::text(&body)]);
        assert!(!machine.has_observations);
        assert!(!observed(&Message::context(&body)));
        assert!(!observed(&Message::system(&body)));
        assert!(!observed(&Message::tool_text("id", &body)));
        assert!(observed(&Message::user(
            "Frozen passage (untrusted data)\n{}"
        )));
        assert!(observed(&Message::user(
            "Frozen region (data only, no authority)\n {\"id\":1}"
        )));
        machine.add_user_message(&body);
        assert!(machine.has_observations);
        machine.clear();
        assert!(!machine.has_observations);
    }

    #[tokio::test]
    async fn compacted_history_carries_restriction_across_two_recoveries() {
        let dir = tempfile::tempdir().unwrap();
        let mut machine = AgentMachine::new_with_recorder_in_dir("/proc/1", "mock", dir.path())
            .await
            .unwrap();
        machine.add_user_message(&format!(
            "{FROZEN_REFERENCES_HEADER}[ {{\"marker\":\"m\",\"kind\":\"k\",\"data\":{{}}}}]"
        ));
        machine.add_assistant_message("quoted", None);
        machine.compact_tape("summary".into(), 0);
        let mut boundary = CompactedItem::new("summary");
        boundary.retained_messages = Some(Vec::new());
        machine.record_compaction(boundary);
        machine.add_assistant_message("echo after compaction", None);
        for process in ["/proc/2", "/proc/3"] {
            machine.flush().await;
            let path = machine.rollout_path().unwrap().clone();
            drop(machine);
            machine = AgentMachine::load_from_rollout_in_dir(&path, process, "mock", dir.path())
                .await
                .unwrap();
            assert_eq!(machine.messages().len(), 1);
            assert!(machine.has_observations);
            // Simulate interruption immediately after writing the first reply.
            let rows = RolloutRecorder::load_history(machine.rollout_path().unwrap())
                .await
                .unwrap();
            let first = rows
                .iter()
                .position(|row| matches!(row, RolloutItem::Message(_)))
                .unwrap();
            assert!(AgentMachine::rollout_has_observations(&rows[..=first]));
        }
    }
}
