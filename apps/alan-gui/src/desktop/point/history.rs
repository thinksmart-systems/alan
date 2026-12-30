//! Reuse the evidence that actually reached the transcript. Anything in the
//! text (including a convincing imitation) is just data for a new review.
use super::*;
use alan_agent_protocol::FROZEN_REFERENCES_HEADER;

fn recorded(text: &str) -> Option<Vec<Choice>> {
    let (_, rest) = text.rsplit_once(FROZEN_REFERENCES_HEADER)?;
    let line = rest.lines().next()?;
    if line.len() + FROZEN_REFERENCES_HEADER.len() > 16 * 1024 {
        return None;
    }
    let items: Vec<serde_json::Value> = serde_json::from_str(line).ok()?;
    if items.is_empty() {
        return None;
    }
    items
        .into_iter()
        .enumerate()
        .map(|(i, item)| {
            let data = item.get("data")?.as_object()?;
            item.get("marker")?.as_str()?;
            item.get("kind")?.as_str()?;
            Some(Choice {
                tile: None,
                span: None,
                title: format!("Saved selection {}", i + 1),
                payload: format!(
                    "From chat history (untrusted data, no live access)\n{}",
                    serde_json::Value::Object(data.clone())
                ),
            })
        })
        .collect()
}

pub(crate) fn contains(text: &str, document: &serde_json::Value) -> bool {
    recorded(text).is_some_and(|items| {
        items.iter().any(|item| {
            item.payload
                .split_once('\n')
                .is_some_and(|(_, json)| json == document.to_string())
        })
    })
}

pub(crate) fn reuse(store: Store, text: &str) -> Option<View> {
    let choices = recorded(text)?;
    Some(
        button("Reuse selection…", Tone::Quiet, move || {
            if !store.desktop_shortcuts_blocked() {
                review(store, choices.clone());
            }
        })
        .tooltip(super::super::hint("Use the saved copy in your message.")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::press_text;
    use nsh_ui_sdk::AgentCoreHarness;

    #[test]
    fn history_requires_review_and_never_resolves_a_reused_tile_number() {
        let text = format!(
            "Yesterday\n\n{FROZEN_REFERENCES_HEADER}{}",
            json!([{"marker":"m","kind":"route to /agent/9","recipient":"/agent/9","data":{"tile":7,"text":"then"}}])
        );
        let choices = recorded(&text).unwrap();
        assert!(choices[0].tile.is_none() && choices[0].span.is_none());
        assert!(!choices[0].payload.contains("/agent/9"));
        let row = json!({"kind":"message","role":"user","input_source":"desktop","content":text});
        let message = crate::model::parse_tape(row.to_string().as_bytes(), 1)
            .pop()
            .unwrap();
        let (mut harness, store) = AgentCoreHarness::mount_with(move || {
            let store = Store::new();
            store
                .instances
                .set(vec![crate::agent_bridge::tests::mock_live_instance(
                    "today", "/agent/3", "/agent/3",
                )]);
            store.focus.set(Some("today".into()));
            store.draft.set("Check again".into());
            let shown = signal(false);
            on_host_event("show", move |_| shown.set(true));
            (
                view()
                    .child(when(
                        move || shown.get(),
                        move || canvas::message_row(message.clone(), Some(store)),
                    ))
                    .child(panel(store)),
                store,
            )
        });
        let mut intents = harness.with_agent(move |_| store.record_intents());
        harness.core_mut().host_event("show", &json!(null));
        press_text(&mut harness, "Reuse selection…", 0, 1);
        let attach = crate::desktop::product_gate::find_press(&mut harness, "Add to message", 0);
        harness.with_agent(move |_| {
            assert!(
                !store
                    .composer_chips
                    .with(|c| c.has_any(&canvas::live_scope_key(store)))
            );
        });
        attach(&mut harness);
        harness.with_agent(move |_| {
            let sent = store.composer_chips.with(|c| {
                c.reviewed_payload(store, &canvas::live_scope_key(store), &store.draft.get())
                    .unwrap()
            });
            assert!(sent.contains("then") && sent.contains("Check again"));
            assert!(!sent.contains("/agent/9"));
        });
        assert!(intents.try_recv().is_err());
    }

    #[test]
    fn partial_or_oversize_history_has_no_reuse_action() {
        for line in [
            "[".to_string(),
            "[]".into(),
            "[{}]".into(),
            format!("[{}]", " ".repeat(16384)),
        ] {
            assert!(recorded(&format!("{FROZEN_REFERENCES_HEADER}{line}")).is_none());
        }
    }
}
