//! Only locally recorded submissions can restore a reviewed recipient.
//! Late failures after recall eviction require review of the original evidence.
use super::*;
use crate::desktop::point::Recipient;

impl ComposerChips {
    pub(crate) fn exchange(&mut self, scope: &str, next: Option<ScopeChips>) -> Option<ScopeChips> {
        let previous = self.scopes.remove(scope);
        if let Some(chips) = next {
            self.scopes.insert(scope.into(), chips);
        }
        previous.filter(|s| !s.references.is_empty() || !s.pastes.is_empty())
    }
}

impl ScopeChips {
    // A delayed failure can outlive the 50-entry recall ring. Accept only
    // frames that round-trip byte for byte. No destination comes from text.
    fn detached(sent: &str, last_id: u64) -> Option<(String, Self)> {
        let (raw, json) = sent.rsplit_once(alan_agent_protocol::FROZEN_REFERENCES_HEADER)?;
        if json.len() > 16 * 1024 || raw.trim_start().starts_with(['!', '/']) {
            return None;
        }
        let frame: Vec<serde_json::Value> = serde_json::from_str(json).ok()?;
        let mut chips = Self::default();
        for entry in frame {
            let marker = entry["marker"].as_str()?;
            let id = marker
                .strip_prefix("〔ref ")?
                .strip_suffix('〕')?
                .parse::<u64>()
                .ok()?;
            let kind = entry["kind"].as_str()?;
            if !(1..=last_id).contains(&id)
                || chips.references.iter().any(|r| r.id == id)
                || kind.contains(['\n', '\r'])
                || !entry["data"].is_object()
            {
                return None;
            }
            let reference = format!("{kind}\n{}", entry["data"]);
            chips.references.push(ReferenceChip {
                id,
                reference: reference.clone(),
                recipient: None,
                detached: true,
                display_label: "Recovered reference".into(),
                preview: reference,
            });
        }
        let block = chips.frozen();
        if block.is_empty() || block.len() > 16 * 1024 || !sent.ends_with(&block) {
            return None;
        }
        Some((raw.strip_suffix("\n\n").unwrap_or(raw).to_owned(), chips))
    }
}

impl Store {
    // Queue previews are lossy. Only an exact local snapshot can recover
    // attachments, including the original recipient and inline markers.
    pub(crate) fn recall_queued_observation(&self, scope: &str, digest: [u8; 32]) -> bool {
        use sha2::{Digest, Sha256};
        let snapshot = self.prompt_history.with(|h| {
            h.scopes
                .get(scope)?
                .entries
                .iter()
                .rev()
                .find(|entry| {
                    let hash: [u8; 32] = Sha256::digest(entry.sent.as_bytes()).into();
                    hash == digest
                })?
                .snapshot
                .clone()
        });
        let Some((raw, chips)) = snapshot else {
            return false;
        };
        self.prompt_history.with(|h| h.reset_cursor(scope));
        self.composer_chips.update(|c| {
            c.exchange(scope, Some(chips));
        });
        self.draft.set(raw);
        true
    }

    pub(crate) fn record_submission(&self, scope: &str, raw: String, sent: String) {
        let mut snapshot = None;
        if !raw.trim_start().starts_with(['!', '/']) {
            self.composer_chips.update(|all| {
                if let Some(chips) = all.exchange(scope, None)
                    && chips.references.iter().any(ReferenceChip::frozen)
                {
                    snapshot = Some((raw, chips));
                }
            });
        }
        self.prompt_history
            .with(|h| h.append(scope, Submission { sent, snapshot }));
    }

    pub(crate) fn recover_observation(
        &self,
        scope: &str,
        sent: String,
    ) -> (String, Option<ScopeChips>) {
        self.prompt_history
            .with(|h| {
                let history = h.scopes.get(scope)?;
                if let Some(item) = history.entries.iter().rev().find(|item| item.sent == sent) {
                    return item.snapshot.clone();
                }
                if history.entries.len() != PROMPT_HISTORY_CAP {
                    return None;
                }
                self.composer_chips
                    .with_untracked(|c| ScopeChips::detached(&sent, c.next_id))
            })
            .map_or((sent, None), |(raw, chips)| (raw, Some(chips)))
    }

    /// Restore history without combining a previous prompt with this draft's
    /// references. A new attachment or a re-review ends keyboard navigation.
    pub(crate) fn recall_prompt(&self, scope: &str, current: &str, up: bool) -> Option<String> {
        let sent = self.prompt_history.with(|h| {
            let history = h.scopes.get(scope)?;
            let cursor = history.cursor.and_then(|i| history.entries.get(i));
            let expected = cursor.and_then(|submission| submission.snapshot.as_ref());
            let unchanged = self.composer_chips.with_untracked(|c| {
                if let Some((raw, chips)) = expected {
                    current == raw && c.scopes.get(scope) == Some(chips)
                } else {
                    !c.has_any(scope) && cursor.is_none_or(|s| s.sent == current)
                }
            });
            if !unchanged {
                h.reset_cursor(scope);
                None
            } else if up {
                h.step_up(scope, current)
            } else {
                h.step_down(scope)
            }
        })?;
        let (raw, chips) = self.recover_observation(scope, sent);
        self.composer_chips.update(|c| {
            c.exchange(scope, chips);
        });
        Some(raw)
    }

    pub(super) fn review_observations(&self, scope: String) {
        let store = *self;
        let Some(to) = Recipient::current(store).filter(|to| to.valid(store, &scope)) else {
            store.toast.set(Some((
                "Select a connected chat or new draft first.".into(),
                false,
            )));
            return;
        };
        let batch = store
            .composer_chips
            .with_untracked(|c| c.references(&scope));
        let evidence = batch
            .iter()
            .filter(|r| r.frozen())
            .map(|r| format!("{} {}", r.marker(), r.reference))
            .collect::<Vec<_>>()
            .join("\n\n");
        if evidence.is_empty() {
            return;
        }
        let message = format!(
            "Keep these observations in the draft for {}? This will not send them.\n\n{evidence}",
            to.label()
        );
        store.request_confirm(
            "Review frozen references",
            message,
            "Keep in draft",
            move || {
                if Recipient::current(store).as_ref() != Some(&to)
                    || !to.valid(store, &scope)
                    || !store
                        .composer_chips
                        .with_untracked(|c| c.references(&scope) == batch)
                {
                    store.toast.set(Some((
                        "Destination or references changed. Review again.".into(),
                        false,
                    )));
                    return;
                }
                store.composer_chips.update(|all| {
                    if let Some(chips) = all.scopes.get_mut(&scope) {
                        for r in chips.references.iter_mut().filter(|r| r.frozen()) {
                            r.detached = false;
                            r.recipient = Some(to.clone());
                        }
                    }
                });
            },
        );
    }
}
