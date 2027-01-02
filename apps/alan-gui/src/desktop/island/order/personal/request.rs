//! A single in-memory return address. Tape and the user's library stay authoritative.
use super::*;
use crate::{
    desktop::point::{Destination, destination},
    model::{Evaluation, Message, Role},
};

#[derive(Clone, PartialEq)]
pub(crate) struct Request {
    origin: Origin,
    target: Destination,
    generation: u64,
    values: Option<Vec<Sample>>,
    document: serde_json::Value,
    pub(crate) selected: Option<std::sync::Arc<Evaluation>>,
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
            selected: None,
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

    pub(super) fn observed(&self, store: Store, result: &Evaluation) -> bool {
        self.current(store)
            && store.with_focused(|i| {
                i.snap
                    .actions
                    .iter()
                    .any(|a| a.evaluation.as_deref() == Some(result))
            }) == Some(true)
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
    if request.selected.is_some() || !request.current(store) {
        return None;
    }
    let (id, program) = store.with_focused(|i| request.reply(&i.snap.messages))??;
    Some((id, program, request.origin))
}

pub(crate) fn review_evaluation(store: Store, result: std::sync::Arc<Evaluation>) -> Option<View> {
    let target = destination(store)?;
    // Do not construct a sharing document or expose the command manual for
    // every visible result. The receipt already owns the exact program.
    let req = Request {
        target,
        origin: Origin::new_command(),
        generation: store.desktop.monitor_rules.with(|b| b.rules.generation),
        values: None,
        document: serde_json::Value::Null,
        selected: Some(result.clone()),
    };
    if !req.observed(store, &result) {
        return None;
    }
    Some(button_sized(
        format!("Review command · {}", result.action),
        Tone::Quiet,
        BtnSize::Xs,
        move || {
            if store.desktop_shortcuts_blocked() {
                return;
            }
            if !untracked(|| req.observed(store, &result)) {
                store
                    .toast
                    .set(Some(("The result changed. Select it again.".into(), false)));
                return;
            }
            store.desktop.method_from.set(None);
            store.desktop.method_trial.set(Some(req.clone()));
            store.palette_open.set(true);
            crate::palette::run(store, &crate::palette::Command::EditDefinition);
        },
    ))
}

pub(crate) fn review_action(store: Store, message: &Message) -> Option<View> {
    let id = message.submission_id.as_deref()?;
    let results = store.with_focused(|i| {
        i.snap
            .actions
            .iter()
            .filter_map(|a| a.evaluation.as_ref())
            .filter(|item| item.submission == id)
            .cloned()
            .collect::<Vec<_>>()
    })?;
    if results.is_empty() {
        // Only an explicit editor request can supply an unverified draft.
        // Never let chat text replace a checked Action.
        return requested_draft(store, message);
    }
    let mut options = row().gap(px(4.)).flex_wrap();
    let mut present = false;
    for result in results {
        if let Some(action) = review_evaluation(store, result) {
            options = options.child(action);
            present = true;
        }
    }
    present.then_some(options)
}

fn requested_draft(store: Store, message: &Message) -> Option<View> {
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
