//! Two-phase offline dreaming execution engine (`Analyze` -> `Organize`),
//! validation, bounded batch selection, and opportunistic deferred job builder.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use tokio_util::sync::CancellationToken;

use crate::agent_machine::AgentMachine;
use crate::agent_machine::task_budget::TaskBudget;
use crate::llm::{LlmClient, Message as LlmMessage, build_generation_request};
use crate::prompts::{
    MEMORY_DREAM_ANALYZE_PROMPT, MEMORY_DREAM_ORGANIZE_PROMPT, MEMORY_INBOX_DIRNAME,
    MEMORY_STORE_FILENAME, MEMORY_TOPICS_DIRNAME, MEMORY_USER_FILENAME,
    ensure_memory_store_layout_at,
};
use crate::redact_secret_tokens;
use crate::runtime::transition::NamespaceGeneration;

use super::{
    DREAM_DEFAULT_LOOKBACK_DAYS, DreamAnalysisPatch, DreamBriefConflict, DreamBudget,
    DreamOrganizeFile, DreamOrganizePlan, DreamRunOutcome, DreamState, ExportedRollout,
    discover_unconsolidated_rollouts, dream_state_path, load_dream_state, save_dream_state_atomic,
};

/// Root index catalog filename maintained by dreaming.
pub const MEMORY_INDEX_FILENAME: &str = "_index.md";

const MAX_ORGANIZED_FILE_BYTES: usize = 102_400; // 100 KiB
const MAX_ANALYZE_OUTPUT_TOKENS: i32 = 16384;
const MAX_ORGANIZE_OUTPUT_TOKENS: i32 = 32768;

/// Deferred job enqueued into `DeferredRuntimeAction` for opportunistic dreaming.
#[derive(Debug, Clone)]
pub(crate) struct MemoryDreamJob {
    pub(crate) budget: Option<TaskBudget>,
    pub(crate) memory_dir: PathBuf,
    pub(crate) rollouts_dir: PathBuf,
    pub(crate) llm_request_timeout_secs: u64,
    pub(crate) dream_budget: DreamBudget,
    pub(crate) warning_context: &'static str,
}

/// Build an opportunistic `MemoryDreamJob` when quiet thresholds are crossed.
pub(crate) fn build_opportunistic_memory_dream_job(
    machine: &AgentMachine,
    memory_dir: Option<PathBuf>,
    llm_request_timeout_secs: u64,
    llm_eval_judge: bool,
    warning_context: &'static str,
) -> Option<MemoryDreamJob> {
    let memory_dir = memory_dir?;
    let current_rollout = machine.rollout_path()?;
    let rollouts_dir = current_rollout.parent()?.to_path_buf();
    let state = load_dream_state(&memory_dir).ok()?;
    let pending_inbox = collect_pending_inbox_items(&memory_dir).len();
    let unconsolidated =
        count_candidate_rollout_files(&rollouts_dir, Some(current_rollout.as_path()), &state);
    if !state.should_trigger_dream(unconsolidated, pending_inbox, Utc::now()) {
        return None;
    }

    Some(MemoryDreamJob {
        budget: machine.task_budget.clone(),
        memory_dir,
        rollouts_dir,
        llm_request_timeout_secs,
        dream_budget: DreamBudget {
            llm_eval_judge,
            ..DreamBudget::default()
        },
        warning_context,
    })
}

/// Run an opportunistic dreaming job via runtime's `NamespaceGeneration`.
pub(crate) async fn run_memory_dream_job_for_runtime_with_cancel(
    generation: &NamespaceGeneration,
    job: &MemoryDreamJob,
    cancel: &CancellationToken,
) -> Result<DreamRunOutcome> {
    run_memory_dream_inner(
        &job.memory_dir,
        &job.rollouts_dir,
        job.dream_budget,
        cancel,
        |system_prompt, user_prompt, max_tokens| async move {
            let request = build_generation_request(
                Some(system_prompt),
                vec![LlmMessage::user(user_prompt)],
                Vec::new(),
                Some(0.0),
                Some(max_tokens),
            );
            let response = generation
                .generate_response_with_retry(request, job.llm_request_timeout_secs, cancel)
                .await
                .context("memory dream generation")?;
            Ok(response.content)
        },
    )
    .await
}

/// Execute a deferred opportunistic dreaming action from the runtime loop.
pub(in crate::runtime) async fn run_deferred_dream_action(
    generation: NamespaceGeneration,
    job: MemoryDreamJob,
    cancel: &CancellationToken,
) -> crate::runtime::transition::DeferredRuntimeActionExit {
    use crate::runtime::transition::DeferredRuntimeActionExit;
    if let Some(budget) = &job.budget
        && let Err(error) = budget.resume().await
    {
        tracing::warn!(%error, "Deferred memory dream job's task budget is closed");
        return DeferredRuntimeActionExit::Completed;
    }
    let generation = generation.with_task_budget(job.budget.clone());
    let result = run_memory_dream_job_for_runtime_with_cancel(&generation, &job, cancel).await;
    if let Some(budget) = &job.budget
        && let Err(error) = budget.settle(!cancel.is_cancelled()).await
    {
        tracing::warn!(%error, "Failed to settle deferred memory dream task budget");
    }
    match result {
        Ok(_) => DeferredRuntimeActionExit::Completed,
        Err(_) if cancel.is_cancelled() => DeferredRuntimeActionExit::Cancelled,
        Err(err) => {
            super::record_dream_failure_best_effort(&job.memory_dir, &format!("{err:#}"));
            tracing::warn!(
                error = %err,
                context = job.warning_context,
                "Opportunistic memory dreaming failed; leaving store and watermark intact"
            );
            DeferredRuntimeActionExit::Completed
        }
    }
}

/// Run one bounded offline dreaming pass using an explicit [`LlmClient`] (CLI and tests).
pub async fn run_memory_dream_with_client(
    llm_client: &mut LlmClient,
    memory_dir: &Path,
    rollouts_dir: &Path,
    budget: DreamBudget,
    cancel: &CancellationToken,
) -> Result<DreamRunOutcome> {
    let client = std::sync::Arc::new(tokio::sync::Mutex::new(llm_client));
    run_memory_dream_inner(
        memory_dir,
        rollouts_dir,
        budget,
        cancel,
        move |system_prompt, user_prompt, max_tokens| {
            let client = std::sync::Arc::clone(&client);
            async move {
                let request = build_generation_request(
                    Some(system_prompt),
                    vec![LlmMessage::user(user_prompt)],
                    Vec::new(),
                    Some(0.0),
                    Some(max_tokens),
                );
                let mut guard = client.lock().await;
                let response = guard
                    .generate(request)
                    .await
                    .context("memory dream client generation")?;
                Ok(response.content)
            }
        },
    )
    .await
}

async fn run_memory_dream_inner<F, Fut>(
    memory_dir: &Path,
    rollouts_dir: &Path,
    budget: DreamBudget,
    cancel: &CancellationToken,
    invoke_llm: F,
) -> Result<DreamRunOutcome>
where
    F: Fn(String, String, i32) -> Fut,
    Fut: std::future::Future<Output = Result<String>>,
{
    ensure_not_cancelled(cancel)?;
    ensure_memory_store_layout_at(memory_dir)
        .with_context(|| format!("ensure memory store layout at {}", memory_dir.display()))?;

    let (mut state, initial_state_digest) = load_dream_state_with_digest(memory_dir)?;
    // Use a rolling lookback window rather than `last_dream_at` so rollouts
    // deferred past `max_rollouts_per_pass` or writer-locked during an earlier
    // pass remain eligible until their IDs are recorded in `processed_rollout_ids`.
    let since = Some(Utc::now() - chrono::Duration::days(DREAM_DEFAULT_LOOKBACK_DAYS));

    let discovered_rollouts =
        discover_unconsolidated_rollouts(rollouts_dir, &state, since, budget.max_rollouts_per_pass)
            .await?;
    let discovered_inbox = collect_pending_inbox_items(memory_dir);

    if discovered_rollouts.is_empty() && discovered_inbox.is_empty() {
        return Ok(DreamRunOutcome {
            skipped_no_work: true,
            ..Default::default()
        });
    }

    // Select a bounded prefix that fits within `max_total_input_chars` so an
    // aggregate batch above the limit still makes forward progress instead of
    // halting every pass on the same unchanged prefix.
    let (rollouts, pending_inbox) = select_bounded_batch(
        discovered_rollouts,
        discovered_inbox,
        budget.max_total_input_chars,
        budget.max_llm_calls,
    );
    let budget_halted = || DreamRunOutcome {
        budget_halted: true,
        ..Default::default()
    };
    if rollouts.is_empty() && pending_inbox.is_empty() {
        return Ok(budget_halted());
    }

    let existing_snapshot = render_existing_memory_snapshot(memory_dir, initial_state_digest);
    let disk_pending = super::load_reflection_proposals(memory_dir).unwrap_or_default();
    let mut llm_calls = 0usize;
    let mut patches = Vec::new();

    // Phase 1: Read-only Analyze over each selected rollout.
    for rollout in &rollouts {
        ensure_not_cancelled(cancel)?;
        if llm_calls + 1 >= budget.max_llm_calls {
            return Ok(budget_halted());
        }
        let pending = super::render_pending_reflection_keys_section(&disk_pending, &patches);
        let user_msg = build_analyze_rollout_prompt(rollout, &existing_snapshot.rendered, &pending);
        llm_calls += 1;
        let raw = invoke_llm(
            MEMORY_DREAM_ANALYZE_PROMPT.to_string(),
            user_msg,
            MAX_ANALYZE_OUTPUT_TOKENS,
        )
        .await?;
        let patch = parse_json_payload::<DreamAnalysisPatch>(&raw)
            .context("parse dream analyze patch for rollout")?;
        patches.push(patch);
    }

    // Analyze selected pending inbox items as one compact batch when present.
    if !pending_inbox.is_empty() {
        ensure_not_cancelled(cancel)?;
        if llm_calls + 1 >= budget.max_llm_calls {
            return Ok(budget_halted());
        }
        let pending = super::render_pending_reflection_keys_section(&disk_pending, &patches);
        let user_msg =
            build_analyze_inbox_prompt(&pending_inbox, &existing_snapshot.rendered, &pending);
        llm_calls += 1;
        let raw = invoke_llm(
            MEMORY_DREAM_ANALYZE_PROMPT.to_string(),
            user_msg,
            MAX_ANALYZE_OUTPUT_TOKENS,
        )
        .await?;
        let patch = parse_json_payload::<DreamAnalysisPatch>(&raw)
            .context("parse dream analyze patch for inbox")?;
        patches.push(patch);
    }

    ensure_not_cancelled(cancel)?;
    if llm_calls >= budget.max_llm_calls {
        return Ok(budget_halted());
    }

    // Phase 2: Single-writer Organize.
    let organize_prompt = build_organize_prompt(&patches, &existing_snapshot.rendered)?;
    let raw_plan = invoke_llm(
        MEMORY_DREAM_ORGANIZE_PROMPT.to_string(),
        organize_prompt,
        MAX_ORGANIZE_OUTPUT_TOKENS,
    )
    .await?;
    let plan =
        parse_json_payload::<DreamOrganizePlan>(&raw_plan).context("parse dream organize plan")?;

    ensure_not_cancelled(cancel)?;
    let validated_files = validate_organize_plan(&plan)?;
    for file in &validated_files {
        let target_path = memory_dir.join(&file.path);
        if target_path.exists() && !existing_snapshot.complete_paths.contains(&file.path) {
            bail!(
                "refusing to replace `{}` because its existing contents were not fully included in the organize snapshot",
                file.path
            );
        }
    }

    // Aggregate recurring multi-rollout reflections (LLM + persisted arena contrasts) and eval-gate.
    let mut all_reflections: Vec<_> = patches
        .iter()
        .flat_map(|p| p.reflections.iter().cloned())
        .collect();
    all_reflections.extend(super::collect_rollout_contrast_reflections(&rollouts).await);
    let raw_proposals = super::aggregate_recurring_reflections(
        &all_reflections,
        super::DEFAULT_REFLECTION_MIN_ROLLOUTS,
    );
    let reflection_proposals = if raw_proposals.is_empty() {
        Vec::new()
    } else {
        let rollout_items = super::reflection_judge::load_rollout_items_for_proposals_with_known(
            rollouts_dir,
            &rollouts,
            &raw_proposals,
        )
        .await;
        if budget.llm_eval_judge {
            super::filter_proposals_with_blind_llm_judge(
                raw_proposals,
                &rollout_items,
                super::DEFAULT_BLIND_JUDGE_MAX_FAILURE_FRAMES,
                super::DEFAULT_BLIND_JUDGE_MAX_CONTROL_FRAMES,
                &invoke_llm,
            )
            .await
        } else {
            super::filter_proposals_by_decision_point_eval(
                raw_proposals,
                &rollout_items,
                super::deterministic_decision_point_evaluator,
            )
        }
    };

    let rollout_ids: Vec<String> = rollouts.iter().map(|r| r.rollout_id.clone()).collect();
    let reflections_proposed =
        super::persist_reflection_proposals(memory_dir, &reflection_proposals)?.len();
    let (files_committed, revision_ids, inbox_processed) = commit_dream_transaction(
        memory_dir,
        &existing_snapshot,
        &validated_files,
        &pending_inbox,
        &patches,
        &mut state,
        &rollout_ids,
        plan.highlights,
        plan.conflicts,
        &reflection_proposals,
    )?;

    if let Err(err) = super::run_memory_store_hygiene(
        memory_dir,
        super::MemoryHygienePolicy::default(),
        Utc::now(),
        false,
    ) {
        tracing::warn!(%err, "Post-dream memory hygiene skipped due to I/O error");
    }

    Ok(DreamRunOutcome {
        rollouts_processed: rollout_ids.len(),
        inbox_processed,
        files_committed,
        revision_ids,
        reflections_proposed,
        budget_halted: false,
        skipped_no_work: false,
    })
}

fn select_bounded_batch(
    rollouts: Vec<ExportedRollout>,
    inbox: Vec<PendingInboxItem>,
    max_chars: usize,
    max_llm_calls: usize,
) -> (Vec<ExportedRollout>, Vec<PendingInboxItem>) {
    // Reserve 1 call for Organize so any non-empty selected batch can finish and commit.
    let mut analyze_calls_left = max_llm_calls.saturating_sub(1);
    if analyze_calls_left == 0 {
        return (Vec::new(), Vec::new());
    }
    let mut used = 0usize;
    let mut selected_rollouts = Vec::new();
    for rollout in rollouts {
        if analyze_calls_left == 0 {
            break;
        }
        let chars = rollout.rendered_text.chars().count();
        if used + chars <= max_chars {
            used += chars;
            analyze_calls_left -= 1;
            selected_rollouts.push(rollout);
        }
    }
    let mut selected_inbox = Vec::new();
    if analyze_calls_left > 0 {
        for item in inbox {
            let chars = item.content.chars().count();
            if selected_inbox.len() < 5 && used + chars <= max_chars {
                used += chars;
                selected_inbox.push(item);
            }
        }
    }
    (selected_rollouts, selected_inbox)
}

/// Validate and sanitize files proposed by Organize before any write touches disk.
pub fn validate_organize_plan(plan: &DreamOrganizePlan) -> Result<Vec<DreamOrganizeFile>> {
    let mut seen = BTreeSet::new();
    let mut validated = Vec::with_capacity(plan.files.len());
    for file in &plan.files {
        let rel = normalize_organize_target_path(&file.path)?;
        ensure!(
            seen.insert(rel.clone()),
            "duplicate target path `{rel}` in dream organize plan"
        );
        let scrubbed = redact_secret_tokens(&file.content);
        ensure!(
            scrubbed.len() <= MAX_ORGANIZED_FILE_BYTES,
            "organized memory file `{rel}` exceeds 100 KiB cap"
        );
        validated.push(DreamOrganizeFile {
            path: rel,
            content: scrubbed,
        });
    }
    Ok(validated)
}

fn normalize_organize_target_path(raw: &str) -> Result<String> {
    let trimmed = raw.trim().strip_prefix("/memory/").unwrap_or(raw.trim());
    ensure!(!trimmed.is_empty(), "empty organize target path");
    ensure!(
        !trimmed.starts_with('/') && !trimmed.contains('\\') && !trimmed.contains('\0'),
        "invalid organize target path `{raw}`"
    );

    let components: Vec<String> = Path::new(trimmed)
        .components()
        .map(|c| match c {
            Component::Normal(s) => s
                .to_str()
                .map(str::to_string)
                .ok_or_else(|| anyhow!("non-UTF-8 path segment in `{raw}`")),
            _ => bail!("path traversal forbidden in `{raw}`"),
        })
        .collect::<Result<Vec<_>>>()?;

    match components.as_slice() {
        [single] if single == MEMORY_STORE_FILENAME || single == MEMORY_INDEX_FILENAME => {
            Ok(single.clone())
        }
        [single] if single == MEMORY_USER_FILENAME => {
            bail!("dreaming must not overwrite user-owned `{MEMORY_USER_FILENAME}`")
        }
        [dir, filename] if dir == MEMORY_TOPICS_DIRNAME => {
            let slug = filename
                .strip_suffix(".md")
                .ok_or_else(|| anyhow!("topic file `{raw}` must end in `.md`"))?;
            ensure!(
                !slug.starts_with("project-summary"),
                "dreaming must not overwrite user-controlled project summary `{raw}`"
            );
            ensure!(
                is_valid_topic_slug(slug),
                "invalid topic slug `{slug}` in `{raw}`"
            );
            Ok(format!("{MEMORY_TOPICS_DIRNAME}/{slug}.md"))
        }
        _ => bail!("disallowed organize target path `{raw}`"),
    }
}

fn is_valid_topic_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 64
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !slug.starts_with('-')
        && !slug.ends_with('-')
}

fn count_candidate_rollout_files(
    rollouts_dir: &Path,
    current_rollout: Option<&Path>,
    state: &DreamState,
) -> usize {
    let Ok(entries) = fs::read_dir(rollouts_dir) else {
        return 0;
    };
    let mut count = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if current_rollout.is_some_and(|active| active == path) {
            continue;
        }
        if path.is_file() && path.extension().is_some_and(|e| e == "jsonl") {
            if super::is_rollout_writer_locked(&path).unwrap_or(true) {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if !state
                .processed_rollout_ids
                .iter()
                .any(|id| stem.ends_with(id))
            {
                count += 1;
            }
        }
    }
    count
}

fn build_analyze_rollout_prompt(
    rollout: &ExportedRollout,
    existing: &str,
    pending: &str,
) -> String {
    format!(
        "<existing_memory>\n{existing}\n</existing_memory>{pending}\n\n<rollout id=\"{}\">\n{}\n</rollout>",
        rollout.rollout_id, rollout.rendered_text
    )
}

fn build_analyze_inbox_prompt(items: &[PendingInboxItem], existing: &str, pending: &str) -> String {
    let rendered = items
        .iter()
        .map(|i| format!("=== {} ===\n{}", i.relative_path, i.content))
        .collect::<Vec<_>>()
        .join("\n\n");
    format!(
        "<existing_memory>\n{existing}\n</existing_memory>{pending}\n\n<pending_inbox>\n{rendered}\n</pending_inbox>"
    )
}

fn build_organize_prompt(patches: &[DreamAnalysisPatch], existing: &str) -> Result<String> {
    let patches_json = serde_json::to_string_pretty(patches)?;
    Ok(format!(
        "<existing_memory>\n{existing}\n</existing_memory>\n\n<analysis_patches>\n{patches_json}\n</analysis_patches>"
    ))
}

fn parse_json_payload<T: for<'de> Deserialize<'de>>(raw: &str) -> Result<T> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|s| s.strip_suffix("```"))
        .map(str::trim)
        .unwrap_or(trimmed);
    if let Ok(parsed) = serde_json::from_str::<T>(stripped) {
        return Ok(parsed);
    }
    if let (Some(start), Some(end)) = (stripped.find('{'), stripped.rfind('}'))
        && start < end
    {
        return serde_json::from_str::<T>(&stripped[start..=end])
            .context("invalid JSON response from dreaming model");
    }
    serde_json::from_str::<T>(stripped).context("invalid JSON response from dreaming model")
}

fn ensure_not_cancelled(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        bail!("memory dreaming cancelled");
    }
    Ok(())
}

const MAX_EXISTING_CONTEXT_CHARS: usize = 24_000;
const REVISIONS_DIR: &str = ".revisions";

#[derive(Debug, Clone)]
struct PendingInboxItem {
    relative_path: String,
    full_path: PathBuf,
    content: String,
}

struct MemorySnapshot {
    rendered: String,
    complete_paths: BTreeSet<String>,
    file_digests: BTreeMap<String, [u8; 32]>,
    dream_state_digest: Option<[u8; 32]>,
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

fn load_dream_state_with_digest(memory_dir: &Path) -> Result<(DreamState, Option<[u8; 32]>)> {
    let path = dream_state_path(memory_dir);
    if !path.exists() {
        return Ok((DreamState::default(), None));
    }
    let bytes = fs::read(&path).with_context(|| format!("read dream state {}", path.display()))?;
    let digest = sha256_bytes(&bytes);
    let state: DreamState = serde_json::from_slice(&bytes)
        .with_context(|| format!("parse dream state {}", path.display()))?;
    Ok((state, Some(digest)))
}

fn render_existing_memory_snapshot(
    memory_dir: &Path,
    dream_state_digest: Option<[u8; 32]>,
) -> MemorySnapshot {
    let mut parts = Vec::new();
    let mut complete_paths = BTreeSet::new();
    let mut file_digests = BTreeMap::new();
    let mut remaining = MAX_EXISTING_CONTEXT_CHARS;

    let mut targets: Vec<(String, PathBuf)> = [
        MEMORY_USER_FILENAME,
        MEMORY_STORE_FILENAME,
        MEMORY_INDEX_FILENAME,
    ]
    .into_iter()
    .map(|rel| (rel.to_string(), memory_dir.join(rel)))
    .collect();

    let topics_dir = memory_dir.join(MEMORY_TOPICS_DIRNAME);
    if topics_dir.is_dir() {
        let mut topic_files = Vec::new();
        collect_md_recursive(&topics_dir, &mut topic_files);
        topic_files.sort();
        for path in topic_files {
            if let Ok(rel) = path.strip_prefix(memory_dir) {
                targets.push((rel.to_string_lossy().replace('\\', "/"), path));
            }
        }
    }

    for (rel, path) in targets {
        let Ok(raw_bytes) = fs::read(&path) else {
            continue;
        };
        file_digests.insert(rel.clone(), sha256_bytes(&raw_bytes));
        let content = String::from_utf8_lossy(&raw_bytes);
        let trimmed = content.trim();
        if trimmed.is_empty() {
            complete_paths.insert(rel);
            continue;
        }
        if remaining == 0 {
            continue;
        }
        let scrubbed = redact_secret_tokens(trimmed);
        let char_len = scrubbed.chars().count();
        if char_len <= remaining {
            remaining -= char_len;
            complete_paths.insert(rel.clone());
            parts.push(format!("=== {rel} ===\n{scrubbed}"));
        } else {
            let snippet: String = scrubbed.chars().take(remaining).collect();
            remaining = 0;
            parts.push(format!("=== {rel} (truncated; read-only) ===\n{snippet}"));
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
fn commit_dream_transaction(
    memory_dir: &Path,
    snapshot: &MemorySnapshot,
    files: &[DreamOrganizeFile],
    pending_inbox: &[PendingInboxItem],
    patches: &[DreamAnalysisPatch],
    state: &mut DreamState,
    rollout_ids: &[String],
    highlights: Vec<String>,
    conflicts: Vec<DreamBriefConflict>,
    reflections: &[super::DreamReflectionProposal],
) -> Result<(Vec<String>, Vec<String>, usize)> {
    let _dream_lock = super::acquire_dream_store_lock(memory_dir, false)?;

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
        let now = Utc::now();
        next_state.record_committed_dream(
            now,
            rollout_ids,
            revisions.clone(),
            highlights,
            conflicts,
        );
        if !reflections.is_empty() {
            next_state.record_pending_reflections(
                now,
                reflections
                    .iter()
                    .take(super::MAX_BRIEF_REFLECTIONS)
                    .cloned()
                    .collect(),
            );
        }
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

fn collect_pending_inbox_items(memory_dir: &Path) -> Vec<PendingInboxItem> {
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
