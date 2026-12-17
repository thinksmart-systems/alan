//! Transactional storage, snapshot fingerprinting, optimistic concurrency checks,
//! `.revisions/` snapshots, and `inbox/` collection for offline memory dreaming.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::prompts::{
    MEMORY_INBOX_DIRNAME, MEMORY_STORE_FILENAME, MEMORY_TOPICS_DIRNAME, MEMORY_USER_FILENAME,
};
use crate::redact_secret_tokens;

use super::engine::{DreamAnalysisPatch, DreamOrganizeFile, MEMORY_INDEX_FILENAME};
use super::{DreamBriefConflict, DreamState, dream_state_path, save_dream_state_atomic};

const MAX_EXISTING_CONTEXT_CHARS: usize = 24_000;
const REVISIONS_DIR: &str = ".revisions";
const DREAM_LOCK_FILENAME: &str = ".dream.lock";

#[derive(Debug, Clone)]
pub(super) struct PendingInboxItem {
    pub(super) relative_path: String,
    pub(super) full_path: PathBuf,
    pub(super) content: String,
}

pub(super) struct MemorySnapshot {
    pub(super) rendered: String,
    pub(super) complete_paths: BTreeSet<String>,
    pub(super) file_digests: BTreeMap<String, [u8; 32]>,
    pub(super) dream_state_digest: Option<[u8; 32]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RevisionEntry {
    revision_id: String,
    created_at: String,
    sha256: String,
    bytes: usize,
    kind: String,
    snapshot_file: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RevisionHistory {
    next_seq: u64,
    entries: Vec<RevisionEntry>,
}

struct StagedWrite {
    rel_path: String,
    target_path: PathBuf,
    prior_bytes: Option<Vec<u8>>,
    temp: NamedTempFile,
}

pub(super) fn render_existing_memory_snapshot(memory_dir: &Path) -> MemorySnapshot {
    let mut parts = Vec::new();
    let mut complete_paths = BTreeSet::new();
    let mut file_digests = BTreeMap::new();
    let mut remaining = MAX_EXISTING_CONTEXT_CHARS;

    let dream_state_digest = fs::read(dream_state_path(memory_dir))
        .ok()
        .map(|bytes| sha256_bytes(&bytes));

    for rel in [
        MEMORY_USER_FILENAME,
        MEMORY_STORE_FILENAME,
        MEMORY_INDEX_FILENAME,
    ] {
        let path = memory_dir.join(rel);
        if let Ok(raw_bytes) = fs::read(&path) {
            file_digests.insert(rel.to_string(), sha256_bytes(&raw_bytes));
            let content = String::from_utf8_lossy(&raw_bytes);
            let trimmed = content.trim();
            if trimmed.is_empty() {
                complete_paths.insert(rel.to_string());
                continue;
            }
            if remaining == 0 {
                continue;
            }
            let scrubbed = redact_secret_tokens(trimmed);
            let char_len = scrubbed.chars().count();
            if char_len <= remaining {
                remaining -= char_len;
                complete_paths.insert(rel.to_string());
                parts.push(format!("=== {rel} ===\n{scrubbed}"));
            } else {
                let snippet: String = scrubbed.chars().take(remaining).collect();
                remaining = 0;
                parts.push(format!("=== {rel} (truncated; read-only) ===\n{snippet}"));
            }
        }
    }

    let topics_dir = memory_dir.join(MEMORY_TOPICS_DIRNAME);
    if topics_dir.is_dir() {
        let mut topic_files = Vec::new();
        collect_md_recursive(&topics_dir, &mut topic_files);
        topic_files.sort();
        for path in topic_files {
            let Ok(raw_bytes) = fs::read(&path) else {
                continue;
            };
            let Ok(rel) = path.strip_prefix(memory_dir) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            file_digests.insert(rel_str.clone(), sha256_bytes(&raw_bytes));
            if remaining == 0 {
                continue;
            }
            let content = String::from_utf8_lossy(&raw_bytes);
            let trimmed = content.trim();
            if trimmed.is_empty() {
                complete_paths.insert(rel_str);
                continue;
            }
            let scrubbed = redact_secret_tokens(trimmed);
            let char_len = scrubbed.chars().count();
            if char_len <= remaining {
                remaining -= char_len;
                complete_paths.insert(rel_str.clone());
                parts.push(format!("=== {rel_str} ===\n{scrubbed}"));
            } else {
                let snippet: String = scrubbed.chars().take(remaining).collect();
                remaining = 0;
                parts.push(format!(
                    "=== {rel_str} (truncated; read-only) ===\n{snippet}"
                ));
            }
        }
    }

    MemorySnapshot {
        rendered: parts.join("\n\n"),
        complete_paths,
        file_digests,
        dream_state_digest,
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "bundles staged dream transaction inputs without an extra wrapper struct"
)]
pub(super) fn commit_dream_transaction(
    memory_dir: &Path,
    snapshot: &MemorySnapshot,
    files: &[DreamOrganizeFile],
    pending_inbox: &[PendingInboxItem],
    patches: &[DreamAnalysisPatch],
    state: &mut DreamState,
    rollout_ids: &[String],
    highlights: Vec<String>,
    conflicts: Vec<DreamBriefConflict>,
) -> Result<(Vec<String>, Vec<String>, usize)> {
    let _dream_lock = acquire_dream_commit_lock(memory_dir)?;

    // Optimistic concurrency check: abort cleanly if `.dream-state.json` or any
    // target file was modified or created concurrently since snapshot time.
    let current_state_digest = fs::read(dream_state_path(memory_dir))
        .ok()
        .map(|bytes| sha256_bytes(&bytes));
    if current_state_digest != snapshot.dream_state_digest {
        bail!("dream state changed concurrently during dreaming; aborting stale commit");
    }

    // Phase A: Pre-flight validate every target (no symlinks, no concurrent edits)
    // and stage all temp files before mutating any live path.
    let mut staged_memory = Vec::with_capacity(files.len());
    for file in files {
        let target_path = memory_dir.join(&file.path);
        ensure_no_symlink_target(memory_dir, &target_path)?;
        let current_bytes = if target_path.exists() {
            Some(
                fs::read(&target_path)
                    .with_context(|| format!("read existing {}", target_path.display()))?,
            )
        } else {
            None
        };
        let current_digest = current_bytes.as_deref().map(sha256_bytes);
        let expected_digest = snapshot.file_digests.get(&file.path).copied();
        if current_digest != expected_digest {
            bail!(
                "memory file `{}` changed concurrently during dreaming; aborting stale commit",
                file.path
            );
        }

        if let Some(parent) = target_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create parent dir for {}", target_path.display()))?;
        }
        let temp = stage_temp_file(&target_path, file.content.as_bytes())?;
        staged_memory.push(StagedWrite {
            rel_path: file.path.clone(),
            target_path,
            prior_bytes: current_bytes,
            temp,
        });
    }

    let mut staged_inbox = Vec::with_capacity(pending_inbox.len());
    for item in pending_inbox {
        ensure_no_symlink_target(memory_dir, &item.full_path)?;
        let new_status = patches
            .iter()
            .flat_map(|p| p.inbox_dispositions.iter())
            .find(|d| d.inbox_path.trim() == item.relative_path)
            .map(|d| {
                if d.action.trim().eq_ignore_ascii_case("discard") {
                    "discarded"
                } else {
                    "consolidated"
                }
            })
            .unwrap_or("consolidated");
        let prior_bytes = fs::read(&item.full_path)
            .with_context(|| format!("read existing inbox {}", item.full_path.display()))?;
        let updated =
            item.content
                .replacen("status: observed", &format!("status: {new_status}"), 1);
        let temp = stage_temp_file(&item.full_path, updated.as_bytes())?;
        staged_inbox.push(StagedWrite {
            rel_path: item.relative_path.clone(),
            target_path: item.full_path.clone(),
            prior_bytes: Some(prior_bytes),
            temp,
        });
    }

    // Record pre-dream revision snapshots only after all pre-flight checks & staging pass.
    let mut revisions = Vec::new();
    for staged in &staged_memory {
        if let Some(prior) = &staged.prior_bytes {
            let prior_text = String::from_utf8_lossy(prior);
            let rev = record_pre_dream_snapshot(memory_dir, &staged.rel_path, &prior_text)?;
            revisions.push(format!("{}:{}", staged.rel_path, rev.revision_id));
        }
    }

    // Phase B: Publish all staged files; roll back any already-published files on error.
    let mut published: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
    let mut committed = Vec::with_capacity(staged_memory.len());
    let publish_result: Result<usize> = (|| {
        for staged in staged_memory {
            let target = staged.target_path;
            let prior = staged.prior_bytes;
            staged
                .temp
                .persist(&target)
                .map_err(|err| err.error)
                .with_context(|| format!("persist {}", target.display()))?;
            published.push((target, prior));
            committed.push(staged.rel_path);
        }
        let mut inbox_count = 0usize;
        for staged in staged_inbox {
            let target = staged.target_path;
            let prior = staged.prior_bytes;
            staged
                .temp
                .persist(&target)
                .map_err(|err| err.error)
                .with_context(|| format!("persist {}", target.display()))?;
            published.push((target, prior));
            inbox_count += 1;
        }
        let mut next_state = state.clone();
        next_state.record_committed_dream(
            Utc::now(),
            rollout_ids,
            revisions.clone(),
            highlights,
            conflicts,
        );
        save_dream_state_atomic(memory_dir, &next_state)?;
        *state = next_state;
        Ok(inbox_count)
    })();

    match publish_result {
        Ok(inbox_processed) => Ok((committed, revisions, inbox_processed)),
        Err(err) => {
            for (target, prior) in published.into_iter().rev() {
                match prior {
                    Some(bytes) => {
                        let _ = write_file_atomic(&target, &bytes);
                    }
                    None => {
                        let _ = fs::remove_file(&target);
                    }
                }
            }
            Err(err)
        }
    }
}

pub(super) fn collect_pending_inbox_items(memory_dir: &Path) -> Vec<PendingInboxItem> {
    let inbox_dir = memory_dir.join(MEMORY_INBOX_DIRNAME);
    if !inbox_dir.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    collect_md_recursive(&inbox_dir, &mut files);
    files.sort();

    let mut pending = Vec::new();
    for path in files {
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        if !content.contains("status: observed") {
            continue;
        }
        let rel = path
            .strip_prefix(memory_dir)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if !rel.is_empty() {
            pending.push(PendingInboxItem {
                relative_path: rel,
                full_path: path,
                content: redact_secret_tokens(&content),
            });
        }
    }
    pending
}

fn acquire_dream_commit_lock(memory_dir: &Path) -> Result<File> {
    let lock_path = memory_dir.join(DREAM_LOCK_FILENAME);
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("open dream lock {}", lock_path.display()))?;
    #[cfg(unix)]
    match file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            bail!("another dreaming commit is already in progress")
        }
        Err(fs::TryLockError::Error(err)) => {
            return Err(err).with_context(|| format!("lock {}", lock_path.display()));
        }
    }
    Ok(file)
}

fn ensure_no_symlink_target(memory_dir: &Path, target_path: &Path) -> Result<()> {
    let mut cursor = memory_dir.to_path_buf();
    let rel = target_path
        .strip_prefix(memory_dir)
        .with_context(|| format!("target {} outside memory dir", target_path.display()))?;
    for component in rel.components() {
        cursor.push(component);
        if let Ok(meta) = fs::symlink_metadata(&cursor) {
            ensure!(
                !meta.file_type().is_symlink(),
                "refusing to write through symlink at {}",
                cursor.display()
            );
        }
    }
    Ok(())
}

fn stage_temp_file(target: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("missing parent directory for {}", target.display()))?;
    let mut temp = NamedTempFile::new_in(parent)
        .with_context(|| format!("create temp file in {}", parent.display()))?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn record_pre_dream_snapshot(
    memory_dir: &Path,
    rel_path: &str,
    prior_content: &str,
) -> Result<RevisionEntry> {
    let key = revision_target_key(rel_path);
    let target_dir = memory_dir.join(REVISIONS_DIR).join(key);
    fs::create_dir_all(&target_dir)?;

    let history_path = target_dir.join("history.json");
    let mut history: RevisionHistory = if history_path.exists() {
        let raw = fs::read(&history_path)?;
        serde_json::from_slice(&raw).unwrap_or_default()
    } else {
        RevisionHistory::default()
    };

    history.next_seq = history.next_seq.saturating_add(1);
    let revision_id = format!("rev-{:04}", history.next_seq);
    let snapshot_file = format!("{revision_id}.snap");
    let scrubbed = redact_secret_tokens(prior_content);
    write_file_atomic(&target_dir.join(&snapshot_file), scrubbed.as_bytes())?;

    let entry = RevisionEntry {
        revision_id,
        created_at: Utc::now().to_rfc3339(),
        sha256: hex::encode(Sha256::digest(scrubbed.as_bytes())),
        bytes: scrubbed.len(),
        kind: "pre_dream".to_string(),
        snapshot_file,
    };
    history.entries.push(entry.clone());
    write_file_atomic(&history_path, &serde_json::to_vec_pretty(&history)?)?;
    Ok(entry)
}

fn revision_target_key(rel_path: &str) -> String {
    let digest = Sha256::digest(rel_path.as_bytes());
    hex::encode(&digest[..12])
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<()> {
    let temp = stage_temp_file(target, bytes)?;
    temp.persist(target)
        .map_err(|err| err.error)
        .with_context(|| format!("persist {}", target.display()))?;
    Ok(())
}

fn collect_md_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_md_recursive(&path, out);
        } else if path.is_file() && path.extension().is_some_and(|e| e == "md") {
            out.push(path);
        }
    }
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}
