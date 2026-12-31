//! A single in-memory return address. Tape and the user's library stay authoritative.
use super::*;
use crate::{
    desktop::point::{Destination, destination},
    model::{Message, Role},
};

#[derive(Clone, PartialEq)]
pub(crate) struct Request {
    origin: Origin,
    target: Destination,
    generation: u64,
    values: Option<Vec<Sample>>,
    document: serde_json::Value,
}

impl Request {
    pub(super) fn new(
        store: Store,
        target: Destination,
        source: &str,
        values: Option<Vec<Sample>>,
        origin: Origin,
    ) -> Self {
        let generation = store.desktop.monitor_rules.with(|b| b.rules.generation);
        let mut document = json!({
            "template": source==START && store.desktop.method_from.with_untracked(|v|v.as_ref().is_none_or(|o|o.site.is_empty())),
            "source": source, "generation": generation, "manual":crate::method::requests::discover(),
            "request": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .map(|t|t.as_nanos().to_string()).unwrap_or_default(),
        });
        if let Some(rows) = &values {
            document["values"] = rows.iter().map(|s| s.value.clone()).collect();
        }
        Self {
            target,
            origin,
            generation,
            values,
            document,
        }
    }

    pub(super) fn payload(&self) -> String {
        format!("Command (reviewed copy, no live access)\n{}", self.document)
    }

    pub(super) fn current(&self, store: Store) -> bool {
        destination(store).as_ref() == Some(&self.target)
            && store.desktop.monitor_rules.with(|b| b.rules.generation) == self.generation
            && self
                .values
                .as_ref()
                .is_none_or(|v| self.origin.rows(store).as_ref() == Some(v))
    }

    fn reply(&self, messages: &[Message]) -> Option<(String, String)> {
        let user = messages.iter().rposition(|m| m.role != Role::Assistant)?;
        let sent = &messages[user];
        let id = sent.submission_id.as_deref()?;
        if sent.role != Role::User
            || !crate::desktop::point::history::contains(&sent.text, &self.document)
        {
            return None;
        }
        let response = messages[user + 1..]
            .iter()
            .rev()
            .find(|m| m.submission_id.as_deref() == Some(id))?;
        if response.text.len() > LIMIT {
            return None;
        }
        // Parse only. An unsolicited model response never triggers compilation or evaluation.
        let program: Program = serde_json::from_str(response.text.trim()).ok()?;
        let original: Program = serde_json::from_str(self.document["source"].as_str()?).ok()?;
        (self.document["template"] == true || program.retains(&original))
            .then(|| (id.to_owned(), json!(program).to_string()))
    }
}

pub(super) fn answer(store: Store) -> Option<(String, String, Origin)> {
    let request = store.desktop.method_request.get()?;
    if !request.current(store) {
        return None;
    }
    let (id, program) = store.with_focused(|i| request.reply(&i.snap.messages))??;
    Some((id, program, request.origin))
}

pub(crate) fn review_action(store: Store, message: &Message) -> Option<View> {
    let id = message.submission_id.as_deref()?;
    if !message.text.trim_start().starts_with('{') {
        return None;
    }
    let answer = untracked(|| answer(store))?;
    if answer.0 != id {
        return None;
    }
    Some(button_sized(
        "Review command…",
        Tone::Plain,
        BtnSize::Xs,
        move || {
            if !store.desktop_shortcuts_blocked()
                && untracked(|| self::answer(store)).as_ref() == Some(&answer)
            {
                store.palette_open.set(true);
                crate::palette::run(store, &crate::palette::Command::EditDefinition);
            }
        },
    ))
}
