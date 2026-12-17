//! Two-phase offline dreaming execution engine (`Analyze` -> `Organize`),
//! validation, bounded batch selection, and opportunistic deferred job builder.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::agent_machine::AgentMachine;
use crate::agent_machine::task_budget::TaskBudget;
use crate::llm::{LlmClient, Message as LlmMessage, build_generation_request};
use crate::prompts::{
    MEMORY_DREAM_ANALYZE_PROMPT, MEMORY_DREAM_ORGANIZE_PROMPT, MEMORY_STORE_FILENAME,
    MEMORY_TOPICS_DIRNAME, MEMORY_USER_FILENAME, ensure_memory_store_layout_at,
};
use crate::redact_secret_tokens;
use crate::runtime::transition::NamespaceGeneration;

use super::commit::{
    PendingInboxItem, collect_pending_inbox_items, commit_dream_transaction,
    render_existing_memory_snapshot,
};
use super::{
    DREAM_DEFAULT_LOOKBACK_DAYS, DreamBriefConflict, DreamState, ExportedRollout,
    discover_unconsolidated_rollouts, load_dream_state,
};

/// Root index catalog filename maintained by dreaming.
pub const MEMORY_INDEX_FILENAME: &str = "_index.md";

const MAX_ORGANIZED_FILE_BYTES: usize = 102_400; // 100 KiB
const MAX_ANALYZE_OUTPUT_TOKENS: i32 = 2048;
const MAX_ORGANIZE_OUTPUT_TOKENS: i32 = 4096;

/// Built-in safety budget for one opportunistic or on-demand dreaming pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DreamBudget {
    /// Maximum finished rollouts processed in one pass.
    pub max_rollouts_per_pass: usize,
    /// Maximum aggregate input characters across rollouts and inbox items.
    pub max_total_input_chars: usize,
    /// Maximum total LLM calls (Analyze + Organize) allowed in one pass.
    pub max_llm_calls: usize,
}

impl Default for DreamBudget {
    fn default() -> Self {
        Self {
            max_rollouts_per_pass: 5,
            max_total_input_chars: 120_000,
            max_llm_calls: 8,
        }
    }
}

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

/// Structured output emitted by one read-only Analyze worker.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamAnalysisPatch {
    #[serde(default)]
    pub facts: Vec<DreamAnalyzedFact>,
    #[serde(default)]
    pub conflicts: Vec<DreamAnalyzedConflict>,
    #[serde(default)]
    pub inbox_dispositions: Vec<DreamInboxDisposition>,
}

/// One candidate durable fact extracted during Analyze.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamAnalyzedFact {
    #[serde(default)]
    pub topic_slug: String,
    #[serde(default)]
    pub statement: String,
    #[serde(default)]
    pub evidence_rollout: String,
    #[serde(default)]
    pub supersedes: Option<String>,
}

/// One unresolved contradiction identified during Analyze.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamAnalyzedConflict {
    #[serde(default)]
    pub target_path: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub existing_claim: String,
    #[serde(default)]
    pub observed_claim: String,
    #[serde(default)]
    pub evidence_rollout: String,
}

/// Disposition for one staged `inbox/` candidate.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamInboxDisposition {
    #[serde(default)]
    pub inbox_path: String,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub reason: String,
}

/// Structured output emitted by the single-writer Organize pass.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamOrganizePlan {
    #[serde(default)]
    pub files: Vec<DreamOrganizeFile>,
    #[serde(default)]
    pub highlights: Vec<String>,
    #[serde(default)]
    pub conflicts: Vec<DreamBriefConflict>,
}

/// One validated file update produced by Organize.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamOrganizeFile {
    pub path: String,
    pub content: String,
}

/// Outcome of one offline dreaming run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DreamRunOutcome {
    pub rollouts_processed: usize,
    pub inbox_processed: usize,
    pub files_committed: Vec<String>,
    pub revision_ids: Vec<String>,
    pub budget_halted: bool,
    pub skipped_no_work: bool,
}

/// Build an opportunistic `MemoryDreamJob` when quiet thresholds are crossed.
pub(crate) fn build_opportunistic_memory_dream_job(
    machine: &AgentMachine,
    memory_dir: Option<PathBuf>,
    llm_request_timeout_secs: u64,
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
        dream_budget: DreamBudget::default(),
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
    ensure_memory_store_layout_at(memory_dir).with_context(|| {
        format!(
            "ensure memory store layout before dreaming at {}",
            memory_dir.display()
        )
    })?;

    let mut state = load_dream_state(memory_dir)?;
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
    );
    if rollouts.is_empty() && pending_inbox.is_empty() {
        return Ok(DreamRunOutcome {
            budget_halted: true,
            ..Default::default()
        });
    }

    let existing_snapshot = render_existing_memory_snapshot(memory_dir);
    let mut llm_calls = 0usize;
    let mut patches = Vec::new();

    // Phase 1: Read-only Analyze over each selected rollout.
    for rollout in &rollouts {
        ensure_not_cancelled(cancel)?;
        if llm_calls + 1 >= budget.max_llm_calls {
            return Ok(DreamRunOutcome {
                budget_halted: true,
                ..Default::default()
            });
        }
        let user_msg = build_analyze_rollout_prompt(rollout, &existing_snapshot.rendered);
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
            return Ok(DreamRunOutcome {
                budget_halted: true,
                ..Default::default()
            });
        }
        let user_msg = build_analyze_inbox_prompt(&pending_inbox, &existing_snapshot.rendered);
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
        return Ok(DreamRunOutcome {
            budget_halted: true,
            ..Default::default()
        });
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

    let rollout_ids: Vec<String> = rollouts.iter().map(|r| r.rollout_id.clone()).collect();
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
    )?;

    Ok(DreamRunOutcome {
        rollouts_processed: rollout_ids.len(),
        inbox_processed,
        files_committed,
        revision_ids,
        budget_halted: false,
        skipped_no_work: false,
    })
}

fn select_bounded_batch(
    rollouts: Vec<ExportedRollout>,
    inbox: Vec<PendingInboxItem>,
    max_chars: usize,
) -> (Vec<ExportedRollout>, Vec<PendingInboxItem>) {
    let mut used = 0usize;
    let mut selected_rollouts = Vec::new();
    for rollout in rollouts {
        let chars = rollout.rendered_text.chars().count();
        if used + chars <= max_chars {
            used += chars;
            selected_rollouts.push(rollout);
        }
    }
    let mut selected_inbox = Vec::new();
    for item in inbox {
        let chars = item.content.chars().count();
        if used + chars <= max_chars {
            used += chars;
            selected_inbox.push(item);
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

fn build_analyze_rollout_prompt(rollout: &ExportedRollout, existing: &str) -> String {
    format!(
        "<existing_memory>\n{existing}\n</existing_memory>\n\n<rollout id=\"{}\">\n{}\n</rollout>",
        rollout.rollout_id, rollout.rendered_text
    )
}

fn build_analyze_inbox_prompt(items: &[PendingInboxItem], existing: &str) -> String {
    let rendered = items
        .iter()
        .map(|i| format!("=== {} ===\n{}", i.relative_path, i.content))
        .collect::<Vec<_>>()
        .join("\n\n");
    format!(
        "<existing_memory>\n{existing}\n</existing_memory>\n\n<pending_inbox>\n{rendered}\n</pending_inbox>"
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
    serde_json::from_str::<T>(stripped).context("invalid JSON response from dreaming model")
}

fn ensure_not_cancelled(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        bail!("memory dreaming cancelled");
    }
    Ok(())
}
