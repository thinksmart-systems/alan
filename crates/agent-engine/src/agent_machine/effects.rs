//! One dedupe index. The continuity reader cannot keep a Machine alive or
//! expose keys, arguments, failure details or result payloads.
use super::{AgentMachine, EffectRecord};
use crate::rollout::EffectStatus;
use alan_agent_protocol::continuity::{Effect, Effects, Outcome};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

#[derive(Default, Debug)]
struct Index {
    revision: u64,
    // A fresh pre-dispatch checkpoint has no observable outcome yet. A
    // recovered checkpoint with no terminal record is genuinely uncertain.
    latest: HashMap<String, (EffectRecord, bool)>,
}

#[derive(Default, Debug)]
pub(super) struct EffectsIndex(Arc<Mutex<Index>>);

#[derive(Default, Clone, Debug)]
pub(crate) struct Reader(Weak<Mutex<Index>>);

impl PartialEq for Reader {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}
impl Eq for Reader {}

impl AgentMachine {
    pub(crate) fn effect_reader(&self) -> Reader {
        Reader(Arc::downgrade(&self.effect_index.0))
    }

    pub(crate) fn has_unknown_effects(&self) -> bool {
        self.effect_index
            .lock()
            .latest
            .values()
            .any(|(e, _)| e.status == EffectStatus::Unknown)
    }

    /// Lookup latest effect record by idempotency key.
    pub fn effect_by_idempotency_key(&self, key: &str) -> Option<EffectRecord> {
        self.effect_index
            .lock()
            .latest
            .get(key)
            .map(|(e, _)| e.clone())
    }
}

impl EffectsIndex {
    fn lock(&self) -> std::sync::MutexGuard<'_, Index> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub(super) fn insert(&mut self, effect: EffectRecord, recovered: bool) {
        let checkpoint =
            !recovered && effect.status == EffectStatus::Unknown && effect.result_digest.is_none();
        let mut index = self.lock();
        index.revision = index.revision.saturating_add(1);
        index
            .latest
            .insert(effect.idempotency_key.clone(), (effect, checkpoint));
    }

    pub(super) fn clear(&mut self) {
        let mut index = self.lock();
        index.revision = index.revision.saturating_add(1);
        index.latest.clear();
    }
}

impl Reader {
    pub(crate) fn observe(&self) -> Option<Effects> {
        let shared = self.0.upgrade()?;
        let index = shared.lock().ok()?;
        let count = index.latest.len();
        if count > Effects::LIMIT {
            return None;
        }
        let mut operations = Vec::with_capacity(count);
        for (record, checkpoint) in index.latest.values() {
            if *checkpoint {
                return None;
            }
            let outcome = match record.status {
                EffectStatus::Applied => Outcome::Applied,
                EffectStatus::Failed => Outcome::Failed,
                EffectStatus::Unknown => Outcome::Unknown,
            };
            operations.push(Effect {
                id: record.effect_id.clone(),
                outcome,
            });
        }
        operations.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        Effects::complete(index.revision.checked_add(1)?, operations)
    }
}
