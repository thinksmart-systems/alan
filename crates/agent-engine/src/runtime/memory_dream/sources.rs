//! The rollout directory is shared across projects. Only a recorder's first
//! header can grant eligibility for a specific Memory Store. Neither a namespace
//! cwd (often the same in every project) nor a model-provided citation can.
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use anyhow::Result;

use super::{DEFAULT_QUIET_ROLLOUT_THRESHOLD, DreamState};
use crate::rollout::{RolloutItem, RolloutRecorder, memory_store_id};

pub(super) fn read_header(path: &Path) -> Option<crate::rollout::AgentMachineMeta> {
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    file.try_lock_shared().ok()?;
    let mut header = String::new();
    BufReader::new(file.take(64 * 1024))
        .read_line(&mut header)
        .ok()?;
    let RolloutItem::AgentMachineMeta(meta) = serde_json::from_str(&header).ok()? else {
        return None;
    };
    Some(meta)
}

fn candidate(path: &Path, store_id: &str) -> Option<crate::rollout::AgentMachineMeta> {
    let meta = read_header(path)?;
    (meta.memory_store_id.as_deref() == Some(store_id) && !meta.rollout_id.is_empty())
        .then_some(meta)
}

pub(super) fn count_candidates(
    rollouts_dir: &Path,
    memory_dir: &Path,
    current: &Path,
    state: &DreamState,
) -> usize {
    let Ok(entries) = fs::read_dir(rollouts_dir) else {
        return 0;
    };
    let store_id = memory_store_id(memory_dir);
    let cutoff = chrono::Utc::now() - chrono::Duration::days(super::DREAM_DEFAULT_LOOKBACK_DAYS);
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| p != current && p.extension().is_some_and(|ext| ext == "jsonl"))
        .filter_map(|path| candidate(&path, &store_id))
        .filter(|meta| !state.processed_rollout_ids.contains(&meta.rollout_id))
        .filter(|meta| {
            chrono::DateTime::parse_from_rfc3339(&meta.started_at).is_ok_and(|at| at >= cutoff)
        })
        .take(DEFAULT_QUIET_ROLLOUT_THRESHOLD)
        .count()
}

pub(super) async fn load_for_store(
    path: &Path,
    store_id: &str,
) -> Result<Option<Vec<RolloutItem>>> {
    let Some(header) = candidate(path, store_id) else {
        return Ok(None);
    };
    let items = RolloutRecorder::load_history(&path.to_owned()).await?;
    // Recheck the data actually loaded rather than relying on the earlier probe.
    let matches = matches!(items.first(), Some(RolloutItem::AgentMachineMeta(meta))
        if meta.memory_store_id.as_deref() == Some(store_id) && meta.rollout_id == header.rollout_id);
    Ok(
        (matches && !crate::agent_machine::AgentMachine::rollout_has_observations(&items))
            .then_some(items),
    )
}
