//! Stage 1 deterministic hybrid candidate pool and baseline selection for pre-turn memory recall.
//!
//! Separates candidate gathering (`RecallCandidate` from lexical BM25 + active `topics/`/project
//! summary + recent `episodic/`/`daily/`) from final `## Runtime Recall Bundle` rendering so both
//! deterministic (`off`) recall and System 1 (`shadow` / `active`) routing share one safe,
//! secret-scrubbed, namespace-scoped scan.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::{MAX_MEMORY_ROUTING_MAX_CANDIDATES, MIN_MEMORY_ROUTING_MAX_CANDIDATES};
use crate::prompts::read_memory_for_prompt;
use crate::redact_secret_tokens;
use crate::tape::{ContentPart, parts_to_text};

use super::tokenizer::{aggregate_query_terms, excerpt_around_match};
use super::{
    MAX_CANDIDATE_SCAN_FILES, MAX_RECALL_FILES, ScannedDoc, collect_markdown_files,
    collect_markdown_files_recursive, compute_file_recency, interleave_recent_fallback_paths,
    is_bootstrapped_verbatim, is_continuity_query, is_domain_query, is_identity_query,
    is_non_stub_markdown, is_recent_query, is_temporal_only_token, load_scanned_docs,
    path_is_safe_recall_file, score_docs_bm25,
};

/// Maximum character length for each candidate preview card sent to System 1.
pub(crate) const MAX_CANDIDATE_PREVIEW_CHARS: usize = 280;

/// Compute proportional 3-channel quotas `(lexical_35%, topic_45%, recent_20%)` summing to `cap`.
pub(crate) fn compute_channel_quotas(max_candidates: usize) -> (usize, usize, usize) {
    let cap = max_candidates.clamp(
        MIN_MEMORY_ROUTING_MAX_CANDIDATES,
        MAX_MEMORY_ROUTING_MAX_CANDIDATES,
    );
    let mut lexical = (cap * 35 + 50) / 100;
    if lexical == 0 {
        lexical = 1;
    }
    let topic = ((cap * 45 + 50) / 100).min(cap.saturating_sub(lexical));
    let recent = cap.saturating_sub(lexical + topic);
    (lexical, topic, recent)
}

/// Compact candidate card serialized into `DecisionRequest.state.candidates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RecallCandidateCard {
    pub(crate) id: String,
    pub(crate) path: String,
    pub(crate) kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bm25_rank: Option<usize>,
    pub(crate) preview: String,
}

/// One validated, secret-scrubbed candidate in the Stage 1 hybrid pool.
#[derive(Debug, Clone)]
pub(crate) struct RecallCandidate {
    pub(crate) id: String,
    pub(crate) full_path: PathBuf,
    pub(crate) relative_path: String,
    pub(crate) kind: &'static str,
    pub(crate) bm25_rank: Option<usize>,
    pub(crate) recency: u64,
    pub(crate) preview: String,
}

impl RecallCandidate {
    pub(crate) fn to_card(&self) -> RecallCandidateCard {
        RecallCandidateCard {
            id: self.id.clone(),
            path: self.relative_path.clone(),
            kind: self.kind,
            bm25_rank: self.bm25_rank,
            preview: self.preview.clone(),
        }
    }
}

/// Deterministic baseline selection used directly when System 1 routing is `off`.
pub(crate) struct BaselineRecallSelection {
    pub(crate) canonical_memory_root: PathBuf,
    pub(crate) query: String,
    pub(crate) selected_paths: Vec<PathBuf>,
}

struct StoreScanContext {
    canonical_memory_root: PathBuf,
    query: String,
    query_terms: BTreeMap<String, f64>,
    identity_query: bool,
    continuity_query: bool,
    domain_query: bool,
    recent_query: bool,
    user_md_path: PathBuf,
    memory_md_path: PathBuf,
    latest_handoff_path: PathBuf,
    user_bootstrapped: bool,
    memory_bootstrapped: bool,
    latest_handoff_bootstrapped: bool,
    episodic_paths: Vec<PathBuf>,
    daily_paths: Vec<PathBuf>,
    topic_paths: Vec<PathBuf>,
    active_summary_path: Option<PathBuf>,
}

/// Collect the deterministic baseline recall paths for a turn (exact legacy behavior).
pub(crate) fn collect_baseline_recall_paths(
    memory_dir: Option<&Path>,
    user_input: Option<&[ContentPart]>,
    project_cwd: Option<&str>,
    memory_bootstrap_section: Option<&str>,
) -> Option<BaselineRecallSelection> {
    let memory_dir = memory_dir?;
    let ctx = prepare_store_scan(
        memory_dir,
        user_input,
        project_cwd,
        memory_bootstrap_section,
    )?;

    if !ctx.identity_query
        && !ctx.continuity_query
        && !ctx.domain_query
        && !ctx.recent_query
        && ctx.query_terms.is_empty()
    {
        return None;
    }

    let (baseline_paths, _ranked) = compute_baseline_and_bm25(memory_dir, &ctx);
    Some(BaselineRecallSelection {
        canonical_memory_root: ctx.canonical_memory_root,
        query: ctx.query,
        selected_paths: baseline_paths,
    })
}

/// Collect both the deterministic baseline paths and the bounded Stage 1 hybrid candidate pool.
///
/// Allocates `max_candidates` (clamped to `1..=64`) proportionally across the three channels
/// (35% BM25, 45% active `topics/` & project summary, 20% recent `episodic/` & `daily/`) with
/// spillover into remaining slots when any channel has fewer files than its quota, deduplicated
/// by canonical path.
/// Collect deterministic Stage 1 hybrid candidates alongside the baseline BM25 selection,
/// returning `(canonical_memory_root, query, baseline_paths, candidates)`.
pub(crate) fn collect_hybrid_recall_candidates(
    memory_dir: Option<&Path>,
    user_input: Option<&[ContentPart]>,
    project_cwd: Option<&str>,
    memory_bootstrap_section: Option<&str>,
    max_candidates: usize,
) -> Option<(PathBuf, String, Vec<PathBuf>, Vec<RecallCandidate>)> {
    let memory_dir = memory_dir?;
    let ctx = prepare_store_scan(
        memory_dir,
        user_input,
        project_cwd,
        memory_bootstrap_section,
    )?;

    let (baseline_paths, ranked) = compute_baseline_and_bm25(memory_dir, &ctx);

    let cap = max_candidates.clamp(
        MIN_MEMORY_ROUTING_MAX_CANDIDATES,
        MAX_MEMORY_ROUTING_MAX_CANDIDATES,
    );
    let (lexical_quota, topic_quota, recent_quota) = compute_channel_quotas(cap);

    let mut bm25_rank_by_path: HashMap<PathBuf, usize> = HashMap::with_capacity(ranked.len());
    let mut scanned_by_path: HashMap<PathBuf, ScannedDoc> = HashMap::with_capacity(ranked.len());
    for (idx, scored) in ranked.into_iter().enumerate() {
        let rank = idx + 1;
        bm25_rank_by_path.insert(scored.doc.path.clone(), rank);
        scanned_by_path.insert(scored.doc.path.clone(), scored.doc);
    }

    // Channel 1: Lexical BM25 ordered by rank ASC.
    let mut lexical_ranked: Vec<(usize, PathBuf)> = bm25_rank_by_path
        .iter()
        .map(|(path, &rank)| (rank, path.clone()))
        .collect();
    lexical_ranked.sort_by_key(|(rank, _)| *rank);
    let lexical_ordered: Vec<PathBuf> = lexical_ranked.into_iter().map(|(_, p)| p).collect();

    // Channel 2: Active project summary first, then eligible topics/*.md by recency DESC.
    let mut topic_pool: Vec<(bool, u64, PathBuf)> = Vec::new();
    let mut topic_seen = BTreeSet::new();
    if let Some(summary_path) = &ctx.active_summary_path
        && path_is_safe_recall_file(summary_path, &ctx.canonical_memory_root)
        && topic_seen.insert(summary_path.clone())
    {
        let rel = relative_memory_path_bare(memory_dir, summary_path);
        let recency = compute_file_recency(summary_path, &rel);
        topic_pool.push((true, recency, summary_path.clone()));
    }
    for path in &ctx.topic_paths {
        if !topic_seen.insert(path.clone()) {
            continue;
        }
        let rel = relative_memory_path_bare(memory_dir, path);
        let recency = compute_file_recency(path, &rel);
        topic_pool.push((false, recency, path.clone()));
    }
    topic_pool.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| right.1.cmp(&left.1))
            .then_with(|| left.2.cmp(&right.2))
    });
    let topic_ordered: Vec<PathBuf> = topic_pool.into_iter().map(|(_, _, p)| p).collect();

    // Channel 3: Recent episodic/ and daily/ by recency DESC.
    let mut recent_pool: Vec<(u64, PathBuf)> = Vec::new();
    let mut recent_seen = BTreeSet::new();
    for path in ctx.episodic_paths.iter().chain(ctx.daily_paths.iter()) {
        if !recent_seen.insert(path.clone()) {
            continue;
        }
        let rel = relative_memory_path_bare(memory_dir, path);
        let recency = compute_file_recency(path, &rel);
        recent_pool.push((recency, path.clone()));
    }
    recent_pool.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    let recent_ordered: Vec<PathBuf> = recent_pool.into_iter().map(|(_, p)| p).collect();

    let mut seen_canonical: BTreeSet<PathBuf> = BTreeSet::new();
    let mut candidates: Vec<RecallCandidate> = Vec::with_capacity(cap);

    let mut admit_from = |paths: &[PathBuf], quota: usize| {
        let mut added = 0usize;
        for path in paths {
            if added >= quota || candidates.len() >= cap {
                break;
            }
            if !path_is_safe_recall_file(path, &ctx.canonical_memory_root) {
                continue;
            }
            let Ok(canonical_path) = fs::canonicalize(path) else {
                continue;
            };
            if !seen_canonical.insert(canonical_path) {
                continue;
            }
            let bm25_rank = bm25_rank_by_path.get(path).copied();
            if let Some(candidate) = build_candidate(
                candidates.len(),
                memory_dir,
                &ctx.canonical_memory_root,
                path,
                bm25_rank,
                &ctx.query,
                scanned_by_path.get(path),
            ) {
                candidates.push(candidate);
                added += 1;
            }
        }
    };

    // Admit explicitly pinned baseline files (e.g. non-bootstrapped `handoffs/LATEST.md`,
    // `USER.md`, `MEMORY.md`) that had no BM25 score so System 1 can evaluate them rather than
    // silently losing continuity/identity context.
    let pinned_non_lexical: Vec<PathBuf> = baseline_paths
        .iter()
        .filter(|path| !bm25_rank_by_path.contains_key(*path))
        .cloned()
        .collect();
    if !pinned_non_lexical.is_empty() {
        admit_from(&pinned_non_lexical, pinned_non_lexical.len());
    }

    // Pass 1: Proportional 35% / 45% / 20% channel allocation.
    admit_from(&lexical_ordered, lexical_quota);
    admit_from(&topic_ordered, topic_quota);
    admit_from(&recent_ordered, recent_quota);

    // Pass 2: Spillover remaining slots up to `cap` when any channel was under-filled.
    admit_from(&lexical_ordered, cap);
    admit_from(&topic_ordered, cap);
    admit_from(&recent_ordered, cap);

    Some((
        ctx.canonical_memory_root,
        ctx.query,
        baseline_paths,
        candidates,
    ))
}

fn prepare_store_scan(
    memory_dir: &Path,
    user_input: Option<&[ContentPart]>,
    project_cwd: Option<&str>,
    memory_bootstrap_section: Option<&str>,
) -> Option<StoreScanContext> {
    if !memory_dir.exists() {
        return None;
    }
    let canonical_memory_root = fs::canonicalize(memory_dir).ok()?;

    let query = user_input
        .map(parts_to_text)
        .unwrap_or_default()
        .trim()
        .to_string();
    if query.is_empty() {
        return None;
    }

    let query_lower = query.to_lowercase();
    let query_terms = aggregate_query_terms(&query);
    let identity_query = is_identity_query(&query_lower);
    let continuity_query = is_continuity_query(&query_lower);
    let domain_query = is_domain_query(&query_lower);
    let recent_query = is_recent_query(&query_lower);

    let user_md_path = memory_dir.join("USER.md");
    let memory_md_path = memory_dir.join("MEMORY.md");
    let latest_handoff_path = memory_dir.join("handoffs").join("LATEST.md");
    let user_bootstrapped =
        is_bootstrapped_verbatim(memory_bootstrap_section, &user_md_path, "USER.md");
    let memory_bootstrapped =
        is_bootstrapped_verbatim(memory_bootstrap_section, &memory_md_path, "MEMORY.md");
    let latest_handoff_bootstrapped = is_bootstrapped_verbatim(
        memory_bootstrap_section,
        &latest_handoff_path,
        "handoffs/LATEST.md",
    );

    let episodic_paths = collect_markdown_files_recursive(
        &memory_dir.join("episodic"),
        &canonical_memory_root,
        MAX_CANDIDATE_SCAN_FILES,
    );
    let daily_paths = collect_markdown_files(
        &memory_dir.join("daily"),
        &canonical_memory_root,
        MAX_CANDIDATE_SCAN_FILES,
    );
    let topic_paths = collect_markdown_files(
        &memory_dir.join("topics"),
        &canonical_memory_root,
        MAX_CANDIDATE_SCAN_FILES,
    )
    .into_iter()
    .filter(|path| {
        crate::runtime::memory_surfaces::project_summary::should_include_topic_markdown(
            memory_dir,
            path,
            project_cwd,
        )
    })
    .collect();
    let active_summary_path =
        crate::runtime::memory_surfaces::project_summary::active_summary_markdown_path(
            memory_dir,
            project_cwd,
        );

    Some(StoreScanContext {
        canonical_memory_root,
        query,
        query_terms,
        identity_query,
        continuity_query,
        domain_query,
        recent_query,
        user_md_path,
        memory_md_path,
        latest_handoff_path,
        user_bootstrapped,
        memory_bootstrapped,
        latest_handoff_bootstrapped,
        episodic_paths,
        daily_paths,
        topic_paths,
        active_summary_path,
    })
}

fn compute_baseline_and_bm25(
    memory_dir: &Path,
    ctx: &StoreScanContext,
) -> (Vec<PathBuf>, Vec<super::ScoredDoc>) {
    let mut selected_paths = Vec::new();
    if ctx.identity_query
        && !ctx.user_bootstrapped
        && is_non_stub_markdown(&ctx.user_md_path, "# User Memory")
    {
        selected_paths.push(ctx.user_md_path.clone());
    }
    if ctx.domain_query
        && !ctx.memory_bootstrapped
        && is_non_stub_markdown(&ctx.memory_md_path, "# Memory")
    {
        selected_paths.push(ctx.memory_md_path.clone());
    }
    if ctx.continuity_query {
        if !ctx.latest_handoff_bootstrapped
            && is_non_stub_markdown(&ctx.latest_handoff_path, "# Latest Handoff")
        {
            selected_paths.push(ctx.latest_handoff_path.clone());
        }
        if let Some(summary_md) = &ctx.active_summary_path {
            selected_paths.push(summary_md.clone());
        }
    }

    let has_non_temporal_query_token = ctx
        .query_terms
        .keys()
        .any(|term| !is_temporal_only_token(term));
    let allow_topics = ctx.domain_query || !ctx.recent_query || has_non_temporal_query_token;

    let mut candidate_paths = Vec::new();
    candidate_paths.extend(ctx.episodic_paths.iter().cloned());
    candidate_paths.extend(ctx.daily_paths.iter().cloned());
    if allow_topics {
        candidate_paths.extend(ctx.topic_paths.iter().cloned());
    }

    for path in collect_markdown_files(
        memory_dir,
        &ctx.canonical_memory_root,
        MAX_CANDIDATE_SCAN_FILES,
    ) {
        let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if (file_name == "USER.md"
            && (ctx.user_bootstrapped || !is_non_stub_markdown(&path, "# User Memory")))
            || (file_name == "MEMORY.md"
                && (ctx.memory_bootstrapped || !is_non_stub_markdown(&path, "# Memory")))
        {
            continue;
        }
        candidate_paths.push(path);
    }
    if !ctx.latest_handoff_bootstrapped
        && is_non_stub_markdown(&ctx.latest_handoff_path, "# Latest Handoff")
        && path_is_safe_recall_file(&ctx.latest_handoff_path, &ctx.canonical_memory_root)
    {
        candidate_paths.push(ctx.latest_handoff_path.clone());
    }

    let docs = load_scanned_docs(
        memory_dir,
        "active",
        &ctx.canonical_memory_root,
        candidate_paths,
        true,
    );
    let ranked = score_docs_bm25(docs, &ctx.query_terms);

    let mut selected_candidate_paths = Vec::new();
    let mut seen_candidate_paths = BTreeSet::new();
    for scored in &ranked {
        if selected_candidate_paths.len() >= MAX_RECALL_FILES {
            break;
        }
        if seen_candidate_paths.insert(scored.doc.path.clone()) {
            selected_candidate_paths.push(scored.doc.path.clone());
        }
    }

    if ctx.recent_query && selected_candidate_paths.len() < MAX_RECALL_FILES {
        for path in interleave_recent_fallback_paths(&ctx.daily_paths, &ctx.episodic_paths) {
            if selected_candidate_paths.len() >= MAX_RECALL_FILES {
                break;
            }
            if seen_candidate_paths.insert(path.clone()) {
                selected_candidate_paths.push(path);
            }
        }
    }
    selected_paths.extend(selected_candidate_paths);

    // Deduplicate and enforce safety on baseline_paths so callers can inspect exact baseline files.
    let mut seen_baseline = BTreeSet::new();
    let baseline_paths = selected_paths
        .into_iter()
        .filter(|path| seen_baseline.insert(path.clone()))
        .filter(|path| path_is_safe_recall_file(path, &ctx.canonical_memory_root))
        .collect();

    (baseline_paths, ranked)
}

fn build_candidate(
    index: usize,
    memory_dir: &Path,
    canonical_memory_root: &Path,
    path: &Path,
    bm25_rank: Option<usize>,
    query: &str,
    cached_doc: Option<&ScannedDoc>,
) -> Option<RecallCandidate> {
    if !path_is_safe_recall_file(path, canonical_memory_root) {
        return None;
    }
    let (relative_path, scrubbed_content, recency) = match cached_doc {
        Some(doc) => (
            doc.relative_path.clone(),
            doc.scrubbed_content.clone(),
            doc.recency,
        ),
        None => {
            let content = read_memory_for_prompt(path).ok()?;
            let scrubbed = redact_secret_tokens(&content);
            if scrubbed.trim().is_empty() {
                return None;
            }
            let relative = relative_memory_path_bare(memory_dir, path);
            let recency = compute_file_recency(path, &relative);
            (relative, scrubbed, recency)
        }
    };
    let trimmed = scrubbed_content.trim();
    if trimmed.is_empty() {
        return None;
    }
    let preview = excerpt_around_match(trimmed, query, MAX_CANDIDATE_PREVIEW_CHARS);
    let kind = classify_candidate_kind(&relative_path);
    Some(RecallCandidate {
        id: format!("c{index}"),
        full_path: path.to_path_buf(),
        relative_path,
        kind,
        bm25_rank,
        recency,
        preview,
    })
}

pub(crate) fn relative_memory_path_bare(memory_dir: &Path, path: &Path) -> String {
    path.strip_prefix(memory_dir)
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"))
}

fn classify_candidate_kind(relative_path: &str) -> &'static str {
    if relative_path.starts_with("topics/project-summary-") {
        "project_summary"
    } else if relative_path.starts_with("topics/") {
        "topic"
    } else if relative_path.starts_with("episodic/") {
        "episodic"
    } else if relative_path.starts_with("daily/") {
        "daily"
    } else if relative_path.starts_with("handoffs/") {
        "handoff"
    } else {
        "root"
    }
}
