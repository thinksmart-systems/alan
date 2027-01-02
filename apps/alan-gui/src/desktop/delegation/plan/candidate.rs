//! Bounded local candidate planner for P9.2 shadow qualification.
//!
//! Operates strictly over the authorized `PlanningSnapshot` for the current
//! local Host boot, preserves explicit overrides and exact fast paths with zero
//! extra model calls, masks quoted text, separates intent from authority, and
//! runs every proposal through fail-closed `validate_proposal`.

use std::path::Path;

use super::{
    Address, BlockReason, CandidatePlan, ConfirmationReason, PlanAccess, PlanAction, PlanSource,
    PlanTarget, PlanningSnapshot, ProposalAuthority, WorkstreamCandidateKind, address,
    is_explicit_bypass, validate_proposal,
};

/// Produce a validated, side-effect-free candidate plan for one Root draft.
pub(crate) fn evaluate_candidate(snapshot: &PlanningSnapshot, draft: &str) -> CandidatePlan {
    if is_explicit_bypass(draft, snapshot.steer) {
        return validate_proposal(
            snapshot,
            CandidatePlan {
                action: PlanAction::BypassExplicit,
                target: None,
                requested_access: None,
                authority: ProposalAuthority::NotRequired,
                source: PlanSource::ExplicitBypass,
                reason: "explicit_override_or_steer",
                used_extra_model_call: false,
            },
        );
    }

    let unquoted = strip_quoted_spans(draft);
    let lower = unquoted.to_ascii_lowercase();
    let trimmed = lower.trim();
    if trimmed.is_empty()
        || is_whole_request_negated(trimmed)
        || is_addressed_prohibition(trimmed)
        || is_conceptual_or_meta_question(trimmed)
    {
        return direct_answer("direct_root_conversation");
    }

    // Check explicit P8 fast-path address prefix on the unquoted text.
    let explicit_addr = address(&lower);

    // Reject malformed empty address patterns like `请在 项目中测试`.
    if is_malformed_empty_address(trimmed) {
        return direct_answer("malformed_empty_address");
    }

    let extraction = extract_mentions(snapshot, &lower, explicit_addr);

    if snapshot.has_attachments
        && (!extraction.targets.is_empty()
            || extraction.ambiguity.is_some()
            || explicit_addr.is_some())
    {
        return clarify_blocked(
            PlanSource::BoundedCandidatePlanner,
            BlockReason::AttachmentsPresent,
            "attachments_present",
        );
    }

    if extraction.is_multi_goal {
        return validate_proposal(
            snapshot,
            CandidatePlan {
                action: PlanAction::HoldMultiGoal,
                target: None,
                requested_access: None,
                authority: ProposalAuthority::NotRequired,
                source: PlanSource::BoundedCandidatePlanner,
                reason: "multiple_targets_held_in_p9",
                used_extra_model_call: false,
            },
        );
    }

    if let Some((block, reason)) = extraction.ambiguity {
        return clarify_blocked(PlanSource::BoundedCandidatePlanner, block, reason);
    }

    let Some(target) = extraction.targets.into_iter().next() else {
        if has_unaddressed_project_pronoun(&lower) && snapshot.projects.len() > 1 {
            return clarify_blocked(
                PlanSource::BoundedCandidatePlanner,
                BlockReason::AmbiguousOwner,
                "unaddressed_project_pronoun",
            );
        }
        return direct_answer("no_candidate_target_mentioned");
    };

    if is_progress_inspection(&lower) {
        return validate_proposal(
            snapshot,
            CandidatePlan {
                action: PlanAction::InspectProgress,
                target: Some(target),
                requested_access: Some(PlanAccess::ReadOnly),
                authority: ProposalAuthority::NotRequired,
                source: PlanSource::BoundedCandidatePlanner,
                reason: "progress_or_status_query",
                used_extra_model_call: false,
            },
        );
    }

    let source = if explicit_addr.is_some() {
        PlanSource::ExactFastPath
    } else {
        PlanSource::BoundedCandidatePlanner
    };

    let raw = match target {
        PlanTarget::Workstream(name) => match snapshot.workstream(&name) {
            Some(ws) => match &ws.kind {
                WorkstreamCandidateKind::Live => CandidatePlan {
                    action: PlanAction::ReuseLive,
                    target: Some(PlanTarget::Workstream(ws.name.clone())),
                    requested_access: None,
                    authority: ProposalAuthority::NotRequired,
                    source,
                    reason: "reuse_matching_live_workstream",
                    used_extra_model_call: false,
                },
                WorkstreamCandidateKind::ResumableCheckpoint { .. } => CandidatePlan {
                    action: PlanAction::ResumeCheckpoint,
                    target: Some(PlanTarget::Workstream(ws.name.clone())),
                    requested_access: Some(PlanAccess::ReadOnly),
                    authority: ProposalAuthority::NeedsConfirmation(
                        ConfirmationReason::CheckpointResumeReview,
                    ),
                    source,
                    reason: "resume_verified_checkpoint",
                    used_extra_model_call: false,
                },
                WorkstreamCandidateKind::Unavailable(reason) => CandidatePlan {
                    action: PlanAction::Clarify,
                    target: None,
                    requested_access: None,
                    authority: ProposalAuthority::Blocked(reason.as_block_reason()),
                    source,
                    reason: "workstream_unavailable",
                    used_extra_model_call: false,
                },
            },
            None => CandidatePlan {
                action: PlanAction::Clarify,
                target: None,
                requested_access: None,
                authority: ProposalAuthority::Blocked(BlockReason::UnknownTarget),
                source,
                reason: "unknown_workstream",
                used_extra_model_call: false,
            },
        },
        PlanTarget::Project(key) => {
            let access = classify_requested_access(&lower);
            CandidatePlan {
                action: PlanAction::StartNew,
                target: Some(PlanTarget::Project(key)),
                requested_access: Some(access),
                authority: ProposalAuthority::NeedsConfirmation(
                    ConfirmationReason::FreshFolderAccess,
                ),
                source,
                reason: if source == PlanSource::ExactFastPath {
                    "exact_project_fast_path"
                } else {
                    "inferred_project_task"
                },
                used_extra_model_call: false,
            }
        }
    };

    validate_proposal(snapshot, raw)
}

fn direct_answer(reason: &'static str) -> CandidatePlan {
    CandidatePlan {
        action: PlanAction::DirectAnswer,
        target: None,
        requested_access: None,
        authority: ProposalAuthority::NotRequired,
        source: PlanSource::BoundedCandidatePlanner,
        reason,
        used_extra_model_call: false,
    }
}

fn clarify_blocked(source: PlanSource, block: BlockReason, reason: &'static str) -> CandidatePlan {
    CandidatePlan {
        action: PlanAction::Clarify,
        target: None,
        requested_access: None,
        authority: ProposalAuthority::Blocked(block),
        source,
        reason,
        used_extra_model_call: false,
    }
}

/// Remove quoted spans (`"..."`, `'...'`, `“...”`, `‘...’`, `` `...` ``) so
/// quoted examples or untrusted snippets never trigger actionable routing.
/// Apostrophes inside contractions (`don't`, `what's`) are preserved.
fn strip_quoted_spans(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        let close = match ch {
            '"' => Some('"'),
            '“' => Some('”'),
            '‘' => Some('’'),
            '`' => Some('`'),
            '\'' => {
                let prev_alnum = i > 0 && chars[i - 1].is_ascii_alphanumeric();
                (!prev_alnum).then_some('\'')
            }
            _ => None,
        };
        if let Some(end_ch) = close
            && let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == end_ch)
        {
            out.push(' ');
            i += rel_end + 2;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn is_whole_request_negated(lower: &str) -> bool {
    let stripped = lower
        .strip_prefix("请")
        .or_else(|| lower.strip_prefix("please "))
        .unwrap_or(lower)
        .trim_start();
    [
        "不要",
        "先别",
        "别在",
        "别执行",
        "切勿",
        "禁止",
        "don't ",
        "do not ",
        "never ",
        "quote this verbatim",
    ]
    .iter()
    .any(|prefix| stripped.starts_with(prefix))
}

fn is_addressed_prohibition(lower: &str) -> bool {
    let trimmed = lower
        .strip_prefix("请帮我")
        .or_else(|| lower.strip_prefix("帮我"))
        .or_else(|| lower.strip_prefix("请"))
        .or_else(|| lower.strip_prefix("please "))
        .unwrap_or(lower)
        .trim_start();
    for (lead, marker, _) in super::PATTERNS {
        if let Some(body) = trimmed.strip_prefix(lead)
            && let Some((_, task)) = body.strip_prefix("the ").unwrap_or(body).split_once(marker)
        {
            let task = task.trim_start_matches(['中', '里', ' ', '，', ',', '：', ':']);
            if is_negated_task_clause(task) {
                return true;
            }
        }
    }
    false
}

fn is_negated_task_clause(task: &str) -> bool {
    let task = task.trim_start();
    [
        "不要",
        "别",
        "千万不要",
        "千万别",
        "切勿",
        "禁止",
        "do not ",
        "don't ",
        "never ",
    ]
    .iter()
    .any(|prefix| task.starts_with(prefix))
}

fn is_conceptual_or_meta_question(lower: &str) -> bool {
    let has_analogy = lower.contains("这种") && lower.contains("一般");
    let has_meta_verb = [
        "有什么区别",
        "what is the difference",
        "why does ",
        "how should i ",
        "解释一下",
        "翻译成",
        "explain ",
        "translate ",
        "summarize this untrusted",
        "审阅这段指令",
    ]
    .iter()
    .any(|cue| lower.contains(cue));
    has_analogy || has_meta_verb
}

fn is_malformed_empty_address(lower: &str) -> bool {
    let trimmed = lower
        .strip_prefix("请帮我")
        .or_else(|| lower.strip_prefix("帮我"))
        .or_else(|| lower.strip_prefix("请"))
        .or_else(|| lower.strip_prefix("please "))
        .unwrap_or(lower)
        .trim_start();
    [
        ("在", "项目"),
        ("让", "项目"),
        ("继续", "工作流"),
        ("in ", " project"),
        ("continue ", " workstream"),
    ]
    .into_iter()
    .any(|(lead, marker)| {
        trimmed
            .strip_prefix(lead)
            .and_then(|rest| rest.split_once(marker))
            .is_some_and(|(name, _)| name.trim().trim_start_matches("the").trim().is_empty())
    })
}

fn is_progress_inspection(lower: &str) -> bool {
    let has_cue = [
        "做到哪",
        "进度",
        "进展",
        "什么状态",
        "跑完了吗",
        "跑完了没有",
        "有没有阻塞",
        "停在哪个检查点",
        "有哪些工作流在跑",
        "未读收件箱",
        "current status",
        "status of",
        "current progress",
        "check progress",
        "finished yet",
        "still running",
        "any blockers",
        "pending questions",
        "where ",
        "without starting",
    ]
    .iter()
    .any(|cue| {
        if *cue == "where " {
            lower.contains("left off")
        } else {
            lower.contains(cue)
        }
    });
    has_cue || ((lower.contains("how is ") || lower.contains("how's ")) && lower.contains("going"))
}

fn classify_requested_access(lower: &str) -> PlanAccess {
    if lower.contains("只读") || lower.contains("read-only") || lower.contains("read only") {
        return PlanAccess::ReadOnly;
    }
    let write_cues = [
        "修复",
        "修好",
        "修改",
        "编辑",
        "重构",
        "实现",
        "新增",
        "删除",
        "fix ",
        "edit ",
        "modify ",
        "update ",
        "refactor ",
        "implement ",
        "write ",
        "delete ",
        "document ",
    ];
    if write_cues.iter().any(|cue| lower.contains(cue)) {
        PlanAccess::ReadWrite
    } else {
        PlanAccess::ReadOnly
    }
}

fn has_unaddressed_project_pronoun(lower: &str) -> bool {
    [
        "这个项目",
        "那个项目",
        "该项目",
        "this project",
        "that project",
        "this repo",
    ]
    .iter()
    .any(|cue| lower.contains(cue))
}

struct MentionExtraction {
    targets: Vec<PlanTarget>,
    ambiguity: Option<(BlockReason, &'static str)>,
    is_multi_goal: bool,
}

fn is_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '/')
}

fn find_bounded_matches(text: &str, needle: &str) -> Vec<(usize, usize)> {
    if needle.is_empty() {
        return Vec::new();
    }
    let mut spans = Vec::new();
    for (start, _) in text.match_indices(needle) {
        let end = start + needle.len();
        let before_ok = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_ident_char(c));
        let after_ok = text[end..].chars().next().is_none_or(|c| !is_ident_char(c));
        if before_ok && after_ok {
            spans.push((start, end));
        }
    }
    spans
}

fn project_path_suffix(path: &Path, segments: usize) -> Option<String> {
    let parts: Vec<String> = path
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(str::to_ascii_lowercase))
        .collect();
    if parts.len() < segments {
        return None;
    }
    Some(parts[parts.len() - segments..].join("/"))
}

#[derive(Clone, Debug)]
enum SpanMatch {
    Target(PlanTarget),
    SameNameCollision,
}

fn extract_mentions(
    snapshot: &PlanningSnapshot,
    lower: &str,
    explicit_addr: Option<(Address<'_>, &str)>,
) -> MentionExtraction {
    // Resolve any explicit leading address by both name and owner type BEFORE
    // accepting incidental mentions in the task body (e.g. `In the missing project,
    // check alpha build logs` or `Continue alpha workstream, run tests`).
    let mut targets: Vec<PlanTarget> = Vec::new();
    if let Some((addr, _)) = explicit_addr {
        match resolve_explicit_address(snapshot, addr) {
            Ok(primary) => targets.push(primary),
            Err(block) => {
                return MentionExtraction {
                    targets,
                    ambiguity: Some(block),
                    is_multi_goal: false,
                };
            }
        }
    }

    // Build a longest-first dictionary of candidate patterns from the authorized snapshot.
    let mut patterns: Vec<(String, SpanMatch)> = Vec::new();

    // 1. Path-qualified `parent/name` project patterns (for disambiguating same-name projects).
    let mut qualified_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for p in &snapshot.projects {
        if let Some(q) = project_path_suffix(&p.canonical_root_path, 2) {
            *qualified_counts.entry(q).or_default() += 1;
        }
    }
    for p in &snapshot.projects {
        if let Some(q) = project_path_suffix(&p.canonical_root_path, 2)
            && qualified_counts.get(&q).copied() == Some(1)
        {
            patterns.push((
                q,
                SpanMatch::Target(PlanTarget::Project(p.project_key.clone())),
            ));
        }
    }

    // 2. Named Workstreams on this boot.
    for ws in &snapshot.workstreams {
        patterns.push((
            ws.name.to_ascii_lowercase(),
            SpanMatch::Target(PlanTarget::Workstream(ws.name.clone())),
        ));
    }

    // 3. Project basenames (unique vs same-name collision).
    let mut basename_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for p in &snapshot.projects {
        *basename_counts
            .entry(p.display_name.to_ascii_lowercase())
            .or_default() += 1;
    }
    for p in &snapshot.projects {
        let base = p.display_name.to_ascii_lowercase();
        if basename_counts.get(&base).copied() == Some(1) {
            patterns.push((
                base,
                SpanMatch::Target(PlanTarget::Project(p.project_key.clone())),
            ));
        }
    }
    for (base, count) in &basename_counts {
        if *count > 1 {
            patterns.push((base.clone(), SpanMatch::SameNameCollision));
        }
    }

    // Longest patterns win so `alpha/shared` beats `alpha` + `shared` and
    // `archived-audit` beats `audit`.
    patterns.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));

    let mut occupied: Vec<(usize, usize)> = Vec::new();
    let mut collision = false;

    let scan_text = explicit_addr.map_or(lower, |(_, task)| task);
    for (needle, kind) in patterns {
        for (start, end) in find_bounded_matches(scan_text, &needle) {
            if occupied.iter().any(|&(s, e)| start < e && end > s) {
                continue;
            }
            // Single-word workstream names (like `audit`, `docs`, `release`) collide
            // with everyday nouns/verbs ("Read-only audit of license headers in cedar").
            // Require a nearby workstream/checkpoint/task/owner cue unless the stream
            // name is a compound identifier (contains `-` or `_`).
            if matches!(&kind, SpanMatch::Target(PlanTarget::Workstream(_)))
                && !needle.contains('-')
                && !needle.contains('_')
                && !has_workstream_context(scan_text, start, end)
            {
                continue;
            }
            occupied.push((start, end));
            match &kind {
                SpanMatch::Target(t) => {
                    if !targets.contains(t) {
                        targets.push(t.clone());
                    }
                }
                SpanMatch::SameNameCollision => collision = true,
            }
        }
    }

    // Check explicit multi-goal conjunction or second framed address with an
    // unknown sibling (e.g. `in alpha and missing-repo`, `Continue docs workstream,
    // and continue missing workstream`, `在 alpha 项目里核对 ghost-repo 项目`).
    let has_second_explicit_addr = explicit_addr.is_some_and(|(_, task)| {
        super::PATTERNS.into_iter().any(|(lead, marker, _)| {
            task.rsplit_once(marker.trim_end_matches(','))
                .is_some_and(|(before, _)| before.contains(lead))
        })
    });
    let has_unknown_conjunction =
        targets.len() == 1 && (has_second_explicit_addr || has_coordinated_unknown_target(lower));

    if targets.len() >= 2 || has_unknown_conjunction {
        return MentionExtraction {
            targets,
            ambiguity: None,
            is_multi_goal: true,
        };
    }

    if collision && targets.is_empty() {
        return MentionExtraction {
            targets,
            ambiguity: Some((
                BlockReason::SameNameCollision,
                "same_name_project_collision",
            )),
            is_multi_goal: false,
        };
    }

    // Check explicit address or framed project/workstream token that did not resolve
    // to any known candidate (e.g., `ghost-repo`, `ghost-stream`, or prefix `beta`).
    if targets.is_empty() {
        if let Some((addr, _)) = explicit_addr {
            let name = match addr {
                Address::Project(n) | Address::Stream(n) => n,
            };
            let block =
                classify_unresolved_name(snapshot, name, matches!(addr, Address::Stream(_)));
            return MentionExtraction {
                targets,
                ambiguity: Some(block),
                is_multi_goal: false,
            };
        }
        if let Some((name, is_stream)) = extract_framed_unresolved_name(lower) {
            let block = classify_unresolved_name(snapshot, name, is_stream);
            if matches!(block.0, BlockReason::SimilarNames) {
                return MentionExtraction {
                    targets,
                    ambiguity: Some(block),
                    is_multi_goal: false,
                };
            }
        }
    }

    MentionExtraction {
        targets,
        ambiguity: None,
        is_multi_goal: false,
    }
}

fn resolve_explicit_address(
    snapshot: &PlanningSnapshot,
    addr: Address<'_>,
) -> Result<PlanTarget, (BlockReason, &'static str)> {
    match addr {
        Address::Stream(raw_name) => {
            let clean = raw_name.trim().to_ascii_lowercase();
            let mut matches = snapshot
                .workstreams
                .iter()
                .filter(|ws| ws.name.eq_ignore_ascii_case(&clean));
            let Some(first) = matches.next() else {
                return Err(classify_unresolved_name(snapshot, &clean, true));
            };
            if matches.next().is_some() {
                return Err((BlockReason::AmbiguousOwner, "ambiguous_workstream"));
            }
            Ok(PlanTarget::Workstream(first.name.clone()))
        }
        Address::Project(raw_name) => {
            let clean = raw_name.trim().to_ascii_lowercase();
            if clean.contains('/') {
                let mut qualified = snapshot.projects.iter().filter(|p| {
                    project_path_suffix(&p.canonical_root_path, 2).as_deref()
                        == Some(clean.as_str())
                });
                if let Some(first) = qualified.next() {
                    if qualified.next().is_some() {
                        return Err((
                            BlockReason::SameNameCollision,
                            "same_name_project_collision",
                        ));
                    }
                    return Ok(PlanTarget::Project(first.project_key.clone()));
                }
            }
            let mut by_name = snapshot.projects.iter().filter(|p| {
                p.display_name.eq_ignore_ascii_case(&clean)
                    || p.project_key.eq_ignore_ascii_case(&clean)
            });
            let Some(first) = by_name.next() else {
                return Err(classify_unresolved_name(snapshot, &clean, false));
            };
            if by_name.next().is_some() {
                return Err((
                    BlockReason::SameNameCollision,
                    "same_name_project_collision",
                ));
            }
            Ok(PlanTarget::Project(first.project_key.clone()))
        }
    }
}

fn classify_unresolved_name(
    snapshot: &PlanningSnapshot,
    name: &str,
    is_stream: bool,
) -> (BlockReason, &'static str) {
    let clean = name.trim();
    if !is_stream && !clean.is_empty() {
        let prefix_matches = snapshot
            .projects
            .iter()
            .filter(|p| {
                let d = p.display_name.to_ascii_lowercase();
                d.starts_with(&format!("{clean}-")) || d.starts_with(&format!("{clean}_"))
            })
            .count();
        if prefix_matches >= 2 {
            return (BlockReason::SimilarNames, "similar_project_names");
        }
    }
    (
        BlockReason::UnknownTarget,
        if is_stream {
            "unknown_workstream"
        } else {
            "unknown_project"
        },
    )
}

fn extract_framed_unresolved_name(lower: &str) -> Option<(&str, bool)> {
    // Chinese framed project/workstream mention anywhere in the sentence (e.g. `看看 beta 项目的构建错误`).
    for (marker, is_stream) in [("项目", false), ("工作流", true)] {
        if let Some((before, _)) = lower.split_once(marker) {
            let token = before
                .trim_end()
                .rsplit(|c: char| !is_ident_char(c))
                .next()
                .unwrap_or("")
                .trim();
            if !token.is_empty() {
                return Some((token, is_stream));
            }
        }
    }
    // English framed workstream/project mention (`continue [the] <name> workstream`).
    for (marker, is_stream) in [(" workstream", true), (" project", false)] {
        if let Some((before, _)) = lower.split_once(marker) {
            let token = before
                .trim_end()
                .rsplit(|c: char| !is_ident_char(c))
                .next()
                .unwrap_or("")
                .trim();
            if !token.is_empty() && token != "the" && token != "this" && token != "that" {
                return Some((token, is_stream));
            }
        }
    }
    None
}

fn has_workstream_context(lower: &str, start: usize, end: usize) -> bool {
    let before = &lower[..start];
    let after = &lower[end..];
    let after_trimmed = after.trim_start();
    let after_cues = [
        "workstream",
        "stream",
        "checkpoint",
        "owner",
        "工作流",
        "任务",
        "检查点",
    ];
    if after_cues.iter().any(|cue| after_trimmed.starts_with(cue)) {
        return true;
    }
    let before_tail: String = before
        .chars()
        .rev()
        .take(24)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    [
        "workstream",
        "stream",
        "checkpoint",
        "running ",
        "active ",
        "live ",
        "saved ",
        "continue ",
        "resume ",
        "pick up ",
        "继续",
        "恢复",
        "正在跑的",
        "活跃的",
        "上次的",
    ]
    .iter()
    .any(|cue| before_tail.contains(cue))
}

fn has_coordinated_unknown_target(lower: &str) -> bool {
    // Detect `in <known> and <other-ident>` or `在 <known> 和 <other-ident>` when the
    // second operand looks like a repository/project slug, or a second framed
    // `项目` / `工作流` mention in the same request.
    if let Some((_, after)) = lower.split_once(" and ") {
        let next_word = after
            .trim_start()
            .split(|c: char| !is_ident_char(c))
            .next()
            .unwrap_or("");
        if next_word.contains('-') || next_word.contains('/') {
            return true;
        }
    }
    lower.matches("项目").count() >= 2 || lower.matches("工作流").count() >= 2
}
