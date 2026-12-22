//! Deterministic, zero-LLM TTL hygiene / garbage collection for Memory Store
//! transient artifacts (`working/`, processed `inbox/`, aged `episodic/` and
//! `daily/`, and expired unedited `topics/project-summary-*` caches).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::prompts::{MEMORY_DAILY_DIRNAME, MEMORY_INBOX_DIRNAME, MEMORY_TOPICS_DIRNAME};

const MEMORY_EPISODIC_DIRNAME: &str = "episodic";
const MEMORY_WORKING_DIRNAME: &str = "working";
const PROJECT_SUMMARY_PREFIX: &str = "project-summary-";
const ROOT_PROJECT_SUMMARY_STEM: &str = "project-summary-root";
const WORKSPACE_NOTE_PREFIX: &str = "workspace-";

/// Retention policy for deterministic Memory Store hygiene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryHygienePolicy {
    /// Remove `working/process-*.md` scratchpad files older than this many days.
    pub working_ttl_days: i64,
    /// Remove non-`observed` (`confirmed`/`consolidated`/`discarded`) `inbox/` files older than this many days.
    pub processed_inbox_ttl_days: i64,
    /// Remove `episodic/` and `daily/` log files older than this many days.
    pub transient_log_ttl_days: i64,
    /// Remove auto-generated, unedited `topics/project-summary-*` caches older than this many days.
    pub project_summary_ttl_days: i64,
}

impl Default for MemoryHygienePolicy {
    fn default() -> Self {
        Self {
            working_ttl_days: 1,
            processed_inbox_ttl_days: 14,
            transient_log_ttl_days: 30,
            project_summary_ttl_days: 14,
        }
    }
}

/// Summary of files reclaimed (or eligible under `dry_run`) by [`run_memory_store_hygiene`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryHygieneReport {
    pub dry_run: bool,
    pub working_removed: usize,
    pub inbox_removed: usize,
    pub episodic_removed: usize,
    pub daily_removed: usize,
    pub project_summaries_removed: usize,
    #[serde(default)]
    pub workspace_notes_removed: usize,
    pub empty_dirs_removed: usize,
    pub bytes_reclaimed: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_paths: Vec<String>,
}

impl MemoryHygieneReport {
    /// Total number of files removed (or eligible to remove when `dry_run` is true).
    pub fn total_files_removed(&self) -> usize {
        self.working_removed
            + self.inbox_removed
            + self.episodic_removed
            + self.daily_removed
            + self.project_summaries_removed
            + self.workspace_notes_removed
    }
}

/// Run deterministic TTL hygiene over a single domain Memory Store directory.
///
/// Never follows symlinks and never touches `MEMORY.md`, `USER.md`, `_index.md`,
/// `handoffs/`, `.revisions/`, `.reflections/`, `proposals/reflections/`,
/// `.dream-state.json`, pending `status: observed` inbox entries, user-edited
/// `project-summary-*` files, or curated transferable topics under `topics/`.
/// Workspace-anchored transient topic notes (`topics/workspace-*.md` or frontmatter
/// `retention: transient`) expire after `project_summary_ttl_days`.
pub fn run_memory_store_hygiene(
    memory_dir: &Path,
    policy: MemoryHygienePolicy,
    now: DateTime<Utc>,
    dry_run: bool,
) -> Result<MemoryHygieneReport> {
    let mut report = MemoryHygieneReport {
        dry_run,
        ..Default::default()
    };
    if !memory_dir.exists() {
        return Ok(report);
    }
    let root_meta = fs::symlink_metadata(memory_dir)
        .with_context(|| format!("inspect memory store {}", memory_dir.display()))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Ok(report);
    }

    let working_cutoff = now - Duration::days(policy.working_ttl_days.max(0));
    let inbox_cutoff = now - Duration::days(policy.processed_inbox_ttl_days.max(0));
    let log_cutoff = now - Duration::days(policy.transient_log_ttl_days.max(0));
    let summary_cutoff = now - Duration::days(policy.project_summary_ttl_days.max(0));

    clean_working(memory_dir, working_cutoff, dry_run, &mut report)?;
    clean_processed_inbox(memory_dir, inbox_cutoff, dry_run, &mut report)?;
    clean_aged_tree(
        memory_dir,
        &memory_dir.join(MEMORY_EPISODIC_DIRNAME),
        log_cutoff,
        dry_run,
        &mut report,
        |r| &mut r.episodic_removed,
    )?;
    clean_aged_tree(
        memory_dir,
        &memory_dir.join(MEMORY_DAILY_DIRNAME),
        log_cutoff,
        dry_run,
        &mut report,
        |r| &mut r.daily_removed,
    )?;
    clean_stale_project_summaries(memory_dir, summary_cutoff, dry_run, &mut report)?;
    clean_stale_workspace_notes(memory_dir, summary_cutoff, dry_run, &mut report)?;

    report.removed_paths.sort();
    Ok(report)
}

fn clean_working(
    memory_dir: &Path,
    cutoff: DateTime<Utc>,
    dry_run: bool,
    report: &mut MemoryHygieneReport,
) -> Result<()> {
    let working_dir = memory_dir.join(MEMORY_WORKING_DIRNAME);
    if !is_real_dir(&working_dir) {
        return Ok(());
    }
    for path in collect_real_files_with_ext(&working_dir, "md", false) {
        if is_older_than(&path, cutoff) {
            reclaim_file(memory_dir, &path, dry_run, report, |r| {
                &mut r.working_removed
            })?;
        }
    }
    Ok(())
}

fn clean_processed_inbox(
    memory_dir: &Path,
    cutoff: DateTime<Utc>,
    dry_run: bool,
    report: &mut MemoryHygieneReport,
) -> Result<()> {
    let inbox_dir = memory_dir.join(MEMORY_INBOX_DIRNAME);
    if !is_real_dir(&inbox_dir) {
        return Ok(());
    }
    for path in collect_real_files_with_ext(&inbox_dir, "md", true) {
        if !is_older_than(&path, cutoff) {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        if content.contains("status: observed") {
            continue;
        }
        reclaim_file(memory_dir, &path, dry_run, report, |r| &mut r.inbox_removed)?;
    }
    if !dry_run {
        report.empty_dirs_removed += prune_empty_subdirs(&inbox_dir);
    }
    Ok(())
}

fn clean_aged_tree<F>(
    memory_dir: &Path,
    dir: &Path,
    cutoff: DateTime<Utc>,
    dry_run: bool,
    report: &mut MemoryHygieneReport,
    counter: F,
) -> Result<()>
where
    F: Fn(&mut MemoryHygieneReport) -> &mut usize,
{
    if !is_real_dir(dir) {
        return Ok(());
    }
    for path in collect_real_files_with_ext(dir, "md", true) {
        if is_older_than(&path, cutoff) {
            reclaim_file(memory_dir, &path, dry_run, report, &counter)?;
        }
    }
    if !dry_run {
        report.empty_dirs_removed += prune_empty_subdirs(dir);
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct ProjectSummaryHygieneMeta {
    #[serde(default)]
    user_edited_sections: Vec<String>,
}

fn clean_stale_project_summaries(
    memory_dir: &Path,
    cutoff: DateTime<Utc>,
    dry_run: bool,
    report: &mut MemoryHygieneReport,
) -> Result<()> {
    let topics_dir = memory_dir.join(MEMORY_TOPICS_DIRNAME);
    if !is_real_dir(&topics_dir) {
        return Ok(());
    }

    let Ok(entries) = fs::read_dir(&topics_dir) else {
        return Ok(());
    };
    let mut grouped: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if ext != "md" && ext != "json" {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !stem.starts_with(PROJECT_SUMMARY_PREFIX) || stem == ROOT_PROJECT_SUMMARY_STEM {
            continue;
        }
        grouped.entry(stem.to_string()).or_default().push(path);
    }

    for (_stem, paths) in grouped {
        // Preserve any summary that has user-edited sections recorded in its JSON sidecar.
        let has_user_edits = paths.iter().any(|p| {
            p.extension().is_some_and(|e| e == "json")
                && fs::read_to_string(p)
                    .ok()
                    .and_then(|raw| serde_json::from_str::<ProjectSummaryHygieneMeta>(&raw).ok())
                    .is_some_and(|meta| !meta.user_edited_sections.is_empty())
        });
        if has_user_edits {
            continue;
        }

        // Only expire the pair when every member file is older than the cutoff.
        if !paths.iter().all(|p| is_older_than(p, cutoff)) {
            continue;
        }
        for path in paths {
            reclaim_file(memory_dir, &path, dry_run, report, |r| {
                &mut r.project_summaries_removed
            })?;
        }
    }

    Ok(())
}

fn clean_stale_workspace_notes(
    memory_dir: &Path,
    cutoff: DateTime<Utc>,
    dry_run: bool,
    report: &mut MemoryHygieneReport,
) -> Result<()> {
    let topics_dir = memory_dir.join(MEMORY_TOPICS_DIRNAME);
    if !is_real_dir(&topics_dir) {
        return Ok(());
    }
    for path in collect_real_files_with_ext(&topics_dir, "md", false) {
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.starts_with(PROJECT_SUMMARY_PREFIX) {
            continue;
        }
        if !is_older_than(&path, cutoff) {
            continue;
        }
        let is_workspace_note = stem.starts_with(WORKSPACE_NOTE_PREFIX)
            || fs::read_to_string(&path)
                .ok()
                .is_some_and(|raw| has_transient_workspace_frontmatter(&raw));
        if !is_workspace_note {
            continue;
        }
        reclaim_file(memory_dir, &path, dry_run, report, |r| {
            &mut r.workspace_notes_removed
        })?;
    }
    Ok(())
}

fn has_transient_workspace_frontmatter(raw: &str) -> bool {
    let mut lines = raw.lines();
    if lines.next().map(str::trim) != Some("---") {
        return false;
    }
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        if trimmed.eq_ignore_ascii_case("retention: transient") {
            return true;
        }
    }
    false
}

fn reclaim_file<F>(
    memory_dir: &Path,
    path: &Path,
    dry_run: bool,
    report: &mut MemoryHygieneReport,
    counter: F,
) -> Result<()>
where
    F: Fn(&mut MemoryHygieneReport) -> &mut usize,
{
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("inspect memory artifact {}", path.display()))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Ok(());
    }
    let bytes = meta.len();
    if !dry_run {
        fs::remove_file(path)
            .with_context(|| format!("remove stale memory artifact {}", path.display()))?;
    }
    *counter(report) += 1;
    report.bytes_reclaimed = report.bytes_reclaimed.saturating_add(bytes);
    if let Ok(rel) = path.strip_prefix(memory_dir) {
        report
            .removed_paths
            .push(rel.to_string_lossy().replace('\\', "/"));
    }
    Ok(())
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| !m.file_type().is_symlink() && m.is_dir())
        .unwrap_or(false)
}

fn is_older_than(path: &Path, cutoff: DateTime<Utc>) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    DateTime::<Utc>::from(modified) < cutoff
}

fn collect_real_files_with_ext(dir: &Path, ext: &str, recursive: bool) -> Vec<PathBuf> {
    let mut collected = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    let mut visited = BTreeSet::new();
    while let Some(current) = stack.pop() {
        if !visited.insert(current.clone()) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() && recursive {
                stack.push(path);
            } else if meta.is_file() && path.extension().is_some_and(|e| e == ext) {
                collected.push(path);
            }
        }
    }
    collected.sort();
    collected
}

fn prune_empty_subdirs(root: &Path) -> usize {
    let mut removed = 0usize;
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !is_real_dir(&path) {
            continue;
        }
        removed += prune_empty_subdirs(&path);
        let is_empty = fs::read_dir(&path)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        if is_empty && fs::remove_dir(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prompts::ensure_memory_store_layout_at;
    use tempfile::TempDir;

    fn write_file_with_age(path: &Path, content: &str, age_days: i64) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
        let target_time = std::time::SystemTime::now()
            - std::time::Duration::from_secs((age_days.max(0) as u64) * 86_400);
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(target_time).unwrap();
    }

    #[test]
    fn hygiene_reclaims_stale_transient_artifacts_while_preserving_durable_memory() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        ensure_memory_store_layout_at(dir).unwrap();

        // Durable & pending files that must never be removed.
        write_file_with_age(&dir.join("MEMORY.md"), "# Memory\n- durable", 90);
        write_file_with_age(&dir.join("USER.md"), "# User\n- morris", 90);
        write_file_with_age(&dir.join("topics/rust-style.md"), "# Rust", 90);
        write_file_with_age(&dir.join("topics/project-summary-root.md"), "# Root", 90);
        write_file_with_age(
            &dir.join("topics/project-summary-edited.json"),
            r#"{"user_edited_sections":["goal"]}"#,
            90,
        );
        write_file_with_age(
            &dir.join("topics/project-summary-edited.md"),
            "# Edited",
            90,
        );
        write_file_with_age(
            &dir.join("inbox/2026/09/30/inbox-pending.md"),
            "---\nstatus: observed\n---\nkeep",
            90,
        );

        // Fresh transient files within TTL.
        write_file_with_age(&dir.join("working/process-fresh.md"), "fresh", 0);
        write_file_with_age(&dir.join("daily/2026-12-19.md"), "fresh", 2);

        // Stale transient files beyond default TTLs.
        write_file_with_age(&dir.join("working/process-old.md"), "stale working", 3);
        write_file_with_age(
            &dir.join("inbox/2026/09/30/inbox-confirmed.md"),
            "---\nstatus: confirmed\n---\ndone",
            20,
        );
        write_file_with_age(
            &dir.join("episodic/2026/09/30/process-old.md"),
            "stale episodic",
            45,
        );
        write_file_with_age(&dir.join("daily/2026-09-30.md"), "stale daily", 45);
        write_file_with_age(
            &dir.join("topics/project-summary-wt-old.json"),
            r#"{"user_edited_sections":[]}"#,
            20,
        );
        write_file_with_age(
            &dir.join("topics/project-summary-wt-old.md"),
            "# Old WT",
            20,
        );

        // Dry run reports exact counts without deleting anything.
        let dry = run_memory_store_hygiene(dir, MemoryHygienePolicy::default(), Utc::now(), true)
            .unwrap();
        assert!(dry.dry_run);
        assert_eq!(dry.working_removed, 1);
        assert_eq!(dry.inbox_removed, 1);
        assert_eq!(dry.episodic_removed, 1);
        assert_eq!(dry.daily_removed, 1);
        assert_eq!(dry.project_summaries_removed, 2);
        assert_eq!(dry.total_files_removed(), 6);
        assert!(dir.join("working/process-old.md").exists());

        // Real run deletes stale files, prunes empty episodic subdirs, preserves durable files.
        let live = run_memory_store_hygiene(dir, MemoryHygienePolicy::default(), Utc::now(), false)
            .unwrap();
        assert!(!live.dry_run);
        assert_eq!(live.total_files_removed(), 6);
        assert!(live.empty_dirs_removed >= 3); // episodic/2026/09/30 -> 09 -> 2026
        assert!(!dir.join("working/process-old.md").exists());
        assert!(!dir.join("inbox/2026/09/30/inbox-confirmed.md").exists());
        assert!(!dir.join("episodic/2026/09/30/process-old.md").exists());
        assert!(!dir.join("daily/2026-09-30.md").exists());
        assert!(!dir.join("topics/project-summary-wt-old.json").exists());
        assert!(!dir.join("topics/project-summary-wt-old.md").exists());

        // Preserved invariants.
        assert!(dir.join("MEMORY.md").exists());
        assert!(dir.join("USER.md").exists());
        assert!(dir.join("topics/rust-style.md").exists());
        assert!(dir.join("topics/project-summary-root.md").exists());
        assert!(dir.join("topics/project-summary-edited.md").exists());
        assert!(dir.join("inbox/2026/09/30/inbox-pending.md").exists());
        assert!(dir.join("working/process-fresh.md").exists());
        assert!(dir.join("daily/2026-12-19.md").exists());
    }

    #[test]
    fn hygiene_expires_workspace_transient_notes_while_preserving_curated_topics_and_proposals() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        ensure_memory_store_layout_at(dir).unwrap();

        // Curated transferable domain procedure topic (aged 90 days) must never be expired.
        write_file_with_age(
            &dir.join("topics/cargo-verification-procedure.md"),
            "---\nname: cargo-verification-procedure\ndescription: Durable verification procedure\n---\n\nAlways run `cargo fmt --check`.\n",
            90,
        );
        // Pending reflection proposal (aged 90 days) must never be expired.
        write_file_with_age(
            &dir.join("proposals/reflections/refl-keep00000001.json"),
            r#"{"id":"refl-keep00000001"}"#,
            90,
        );
        // Fresh workspace-anchored transient note within TTL must be preserved.
        write_file_with_age(
            &dir.join("topics/workspace-fresh-branch.md"),
            "---\nname: workspace-fresh-branch\nscope: workspace\nretention: transient\n---\n\nIn this workspace branch is active.\n",
            2,
        );

        // Stale workspace-anchored transient notes beyond TTL must expire cleanly.
        write_file_with_age(
            &dir.join("topics/workspace-old-mapping.md"),
            "---\nname: workspace-old-mapping\nscope: workspace\nretention: transient\n---\n\nIn this workspace file X maps to Y.\n",
            30,
        );
        write_file_with_age(
            &dir.join("topics/ephemeral-env-quirk.md"),
            "---\nname: ephemeral-env-quirk\nscope: workspace\nretention: transient\n---\n\nIn this workspace port 4321 was busy.\n",
            30,
        );

        let dry = run_memory_store_hygiene(dir, MemoryHygienePolicy::default(), Utc::now(), true)
            .unwrap();
        assert_eq!(dry.workspace_notes_removed, 2);
        assert!(dir.join("topics/workspace-old-mapping.md").exists());
        assert!(dir.join("topics/ephemeral-env-quirk.md").exists());

        let live = run_memory_store_hygiene(dir, MemoryHygienePolicy::default(), Utc::now(), false)
            .unwrap();
        assert_eq!(live.workspace_notes_removed, 2);
        assert!(!dir.join("topics/workspace-old-mapping.md").exists());
        assert!(!dir.join("topics/ephemeral-env-quirk.md").exists());

        // Curated transferable topic, pending reflection proposal, and fresh workspace note survive.
        assert!(dir.join("topics/cargo-verification-procedure.md").exists());
        assert!(
            dir.join("proposals/reflections/refl-keep00000001.json")
                .exists()
        );
        assert!(dir.join("topics/workspace-fresh-branch.md").exists());
    }
}
