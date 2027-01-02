//! Bounded local candidate planner for P9.2 shadow qualification.
//!
//! Operates strictly over the authorized `PlanningSnapshot` for the current
//! local Host boot, preserves explicit overrides and exact fast paths with zero
//! extra model calls, masks quoted text, separates intent from authority, and
//! runs every proposal through fail-closed `validate_proposal`.

use super::{
    Address, BlockReason, CandidatePlan, ConfirmationReason, PlanAccess, PlanAction, PlanSource,
    PlanTarget, PlanningSnapshot, ProposalAuthority, WorkstreamCandidateKind, address,
    candidate_match::{
        find_bounded_matches, has_chinese_owner_cue, has_coordinated_unknown_target,
        has_english_owner_cue, has_workstream_context, is_chinese_project_compound,
        is_chinese_project_pronoun_before, is_followed_by_workstream_noun, is_generic_project_word,
        is_generic_stream_word, is_ident_char, path_ends_with_ci, project_path_suffix,
    },
    candidate_text::{
        classify_requested_access, has_unaddressed_project_pronoun, is_addressed_prohibition,
        is_analogy_question, is_conceptual_meta_question, is_malformed_empty_address,
        is_meta_question, is_progress_inspection, is_whole_request_negated,
        normalize_unquoted_lower, strip_quoted_spans,
    },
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
    let lower = normalize_unquoted_lower(&unquoted);
    let trimmed = lower.trim();
    if trimmed.is_empty() || is_whole_request_negated(trimmed) || is_addressed_prohibition(trimmed)
    {
        return direct_answer("direct_root_conversation");
    }

    // Reject malformed empty address patterns like `请在 项目中测试`.
    if is_malformed_empty_address(trimmed) {
        return direct_answer("malformed_empty_address");
    }

    // Check explicit P8 fast-path address prefix on the unquoted text first.
    let explicit_addr = address(&lower);

    // Pure conceptual / comparative / analogy questions stay in Root unless
    // explicitly addressed via a real P8 prefix (not an analogy phrase like `在 maple 这种小型项目里`).
    let analogy_in_addr = explicit_addr.is_some_and(|(addr, _)| {
        let raw = match addr {
            Address::Project(n) | Address::Stream(n) => n,
        };
        raw.contains("这种") || raw.contains("这类")
    });
    if (explicit_addr.is_none() || analogy_in_addr)
        && (is_conceptual_meta_question(trimmed) || is_analogy_question(trimmed))
    {
        return direct_answer("direct_root_conversation");
    }

    let framed_addrs = extract_all_framed_owner_addresses(snapshot, &lower);
    let primary_framed = if explicit_addr.is_none() {
        framed_addrs.first().copied()
    } else {
        None
    };

    if explicit_addr.is_none() && primary_framed.is_none() && is_meta_question(trimmed) {
        return direct_answer("direct_root_conversation");
    }

    // Reject framed addresses that carry no task (`在 maple 项目`, `In the maple project,`).
    if explicit_addr.is_none()
        && let Some((_, (start, end))) = primary_framed
        && framed_addrs.len() == 1
        && !has_task_outside_span(&lower, start, end)
    {
        return direct_answer("empty_framed_task");
    }

    let extraction = extract_mentions(snapshot, &lower, explicit_addr, &framed_addrs);

    if snapshot.has_attachments
        && (!extraction.targets.is_empty()
            || extraction.ambiguity.is_some()
            || explicit_addr.is_some()
            || primary_framed.is_some())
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

fn has_task_outside_span(lower: &str, start: usize, end: usize) -> bool {
    let before = lower[..start]
        .trim()
        .trim_end_matches("the")
        .trim()
        .trim_matches(|c: char| matches!(c, ',' | ':' | '.' | '，' | '：' | '。' | ' '));
    let before_has_task = !before.is_empty()
        && !matches!(
            before,
            "in" | "on"
                | "for"
                | "please in"
                | "please on"
                | "please for"
                | "在"
                | "让"
                | "请"
                | "请在"
                | "请让"
                | "帮我在"
                | "帮我让"
                | "请帮我在"
                | "请帮我让"
                | "对"
        );
    let after = lower[end..].trim_matches(|c: char| {
        matches!(
            c,
            '中' | '里'
                | '内'
                | ','
                | ':'
                | '.'
                | '?'
                | '!'
                | '，'
                | '：'
                | '。'
                | '？'
                | '！'
                | ' '
        )
    });
    before_has_task || !after.is_empty()
}

struct MentionExtraction {
    targets: Vec<PlanTarget>,
    ambiguity: Option<(BlockReason, &'static str)>,
    is_multi_goal: bool,
}

#[derive(Clone, Debug)]
enum SpanMatch {
    Target(PlanTarget),
    SameNameCollision,
}

fn has_project_or_prefix_evidence(snapshot: &PlanningSnapshot, token: &str) -> bool {
    snapshot.projects.iter().any(|p| {
        let base = p.display_name.to_ascii_lowercase();
        base == token
            || p.project_key.eq_ignore_ascii_case(token)
            || path_ends_with_ci(&p.canonical_root_path, token)
            || base.starts_with(&format!("{token}-"))
            || base.starts_with(&format!("{token}_"))
    })
}

/// Extract ALL explicit addressing/action-framed owner phrases (`<name> workstream`,
/// `<name> project`, `<name> 工作流`, `<name> 项目`) in textual order.
fn extract_all_framed_owner_addresses<'a>(
    snapshot: &PlanningSnapshot,
    lower: &'a str,
) -> Vec<(Address<'a>, (usize, usize))> {
    let mut found: Vec<(Address<'a>, (usize, usize))> = Vec::new();
    let mut occupied: Vec<(usize, usize)> = Vec::new();

    // 1. Workstream frames first so `<name> workstream` / `<name> 工作流` enforces stream type.
    // Bare ` stream` only counts when the preceding token is a known workstream name so
    // technical phrases (`event stream`, `byte stream`, `audio stream`) are never hijacked.
    for (marker, is_cn, require_known) in [
        ("工作流", true, false),
        (" workstream", false, false),
        (" stream", false, true),
    ] {
        for (m_pos, _) in lower.match_indices(marker) {
            let after_end = m_pos + marker.len();
            if !is_cn && lower[after_end..].chars().next().is_some_and(is_ident_char) {
                continue;
            }
            let before = lower[..m_pos].trim_end();
            let token_start = before.rfind(|c: char| !is_ident_char(c)).map_or(0, |idx| {
                idx + before[idx..].chars().next().map_or(1, char::len_utf8)
            });
            let token = &before[token_start..];
            if token.is_empty() || is_generic_stream_word(token) {
                continue;
            }
            if require_known && snapshot.workstream(token).is_none() {
                continue;
            }
            let span = (token_start, after_end);
            if occupied.iter().any(|&(s, e)| span.0 < e && span.1 > s) {
                continue;
            }
            let prefix = &before[..token_start];
            let ok = if is_cn {
                has_chinese_owner_cue(prefix, true)
            } else {
                has_english_owner_cue(prefix, &lower[after_end..], true)
            };
            if ok {
                occupied.push(span);
                found.push((Address::Stream(token), span));
            }
        }
    }

    // 2. Project frames (only when bound projects exist so brand-new hosts with zero
    // bound projects keep plain chat like `Summarize the Alpha project` in Root).
    if !snapshot.projects.is_empty() {
        for (marker, is_cn) in [("项目", true), (" project", false)] {
            for (m_pos, _) in lower.match_indices(marker) {
                let after_end = m_pos + marker.len();
                if !is_cn && lower[after_end..].chars().next().is_some_and(is_ident_char) {
                    continue;
                }
                if is_cn
                    && (is_chinese_project_compound(&lower[after_end..])
                        || is_chinese_project_pronoun_before(&lower[..m_pos]))
                {
                    continue;
                }
                let before = lower[..m_pos].trim_end();
                let token_start = before.rfind(|c: char| !is_ident_char(c)).map_or(0, |idx| {
                    idx + before[idx..].chars().next().map_or(1, char::len_utf8)
                });
                let token = &before[token_start..];
                if token.is_empty() {
                    continue;
                }
                if is_generic_project_word(token)
                    && !has_project_or_prefix_evidence(snapshot, token)
                {
                    continue;
                }
                let span = (token_start, after_end);
                if occupied.iter().any(|&(s, e)| span.0 < e && span.1 > s) {
                    continue;
                }
                let prefix = &before[..token_start];
                let ok = if is_cn {
                    has_chinese_owner_cue(prefix, false)
                } else {
                    has_english_owner_cue(prefix, &lower[after_end..], false)
                };
                if ok {
                    occupied.push(span);
                    found.push((Address::Project(token), span));
                }
            }
        }
    }

    found.sort_by_key(|(_, (start, _))| *start);
    found
}

fn same_framed_owner(a: Address<'_>, b: Address<'_>) -> bool {
    match (a, b) {
        (Address::Project(x), Address::Project(y)) | (Address::Stream(x), Address::Stream(y)) => {
            x.eq_ignore_ascii_case(y)
        }
        _ => false,
    }
}

fn extract_mentions(
    snapshot: &PlanningSnapshot,
    lower: &str,
    explicit_addr: Option<(Address<'_>, &str)>,
    framed_addrs: &[(Address<'_>, (usize, usize))],
) -> MentionExtraction {
    let mut targets: Vec<PlanTarget> = Vec::new();
    let mut occupied: Vec<(usize, usize)> = Vec::new();
    let mut target_spans: Vec<(usize, usize)> = Vec::new();

    // Multiple distinct framed owner addresses (`Fix the maple project and update the missing project`,
    // `Continue the docs workstream, and resume the missing workstream`) are multi-goal in P9.
    if let Some(&(first_addr, _)) = framed_addrs.first()
        && framed_addrs
            .iter()
            .skip(1)
            .any(|&(other, _)| !same_framed_owner(first_addr, other))
    {
        return MentionExtraction {
            targets,
            ambiguity: None,
            is_multi_goal: true,
        };
    }

    let scan_text = explicit_addr.map_or(lower, |(_, task)| task);
    let scan_offset = lower.len().saturating_sub(scan_text.len());

    if let Some((addr, _)) = explicit_addr {
        // Any additional framed owner in the task body after an explicit address is multi-goal.
        if framed_addrs
            .iter()
            .any(|&(other, (s, _))| s >= scan_offset && !same_framed_owner(addr, other))
        {
            return MentionExtraction {
                targets,
                ambiguity: None,
                is_multi_goal: true,
            };
        }
        match resolve_explicit_address(snapshot, addr) {
            Ok(primary) => {
                targets.push(primary);
                target_spans.push((0, scan_offset));
            }
            Err(block) => {
                return MentionExtraction {
                    targets,
                    ambiguity: Some(block),
                    is_multi_goal: false,
                };
            }
        }
    } else if let Some(&(addr, span)) = framed_addrs.first() {
        match resolve_explicit_address(snapshot, addr) {
            Ok(primary) => {
                targets.push(primary);
                occupied.push(span);
                target_spans.push(span);
            }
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
    for (q, count) in &qualified_counts {
        if *count > 1 {
            patterns.push((q.clone(), SpanMatch::SameNameCollision));
        }
    }

    // 2. Named Workstreams on this boot.
    for ws in &snapshot.workstreams {
        patterns.push((
            ws.name.to_ascii_lowercase(),
            SpanMatch::Target(PlanTarget::Workstream(ws.name.clone())),
        ));
    }

    // 3. Unique `project_key` identifiers (skip if colliding with any other project's display_name).
    let mut key_or_name_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for p in &snapshot.projects {
        let base = p.display_name.to_ascii_lowercase();
        let key = p.project_key.to_ascii_lowercase();
        *key_or_name_counts.entry(base.clone()).or_default() += 1;
        if key != base {
            *key_or_name_counts.entry(key).or_default() += 1;
        }
    }
    for p in &snapshot.projects {
        let key_lower = p.project_key.to_ascii_lowercase();
        let base_lower = p.display_name.to_ascii_lowercase();
        if key_lower != base_lower && key_or_name_counts.get(&key_lower).copied() == Some(1) {
            patterns.push((
                key_lower,
                SpanMatch::Target(PlanTarget::Project(p.project_key.clone())),
            ));
        }
    }

    // 4. Project basenames (unique vs same-name collision).
    for p in &snapshot.projects {
        let base = p.display_name.to_ascii_lowercase();
        if key_or_name_counts.get(&base).copied() == Some(1) {
            patterns.push((
                base,
                SpanMatch::Target(PlanTarget::Project(p.project_key.clone())),
            ));
        }
    }
    for (ident, count) in &key_or_name_counts {
        if *count > 1 {
            patterns.push((ident.clone(), SpanMatch::SameNameCollision));
        }
    }

    // Longest patterns win so `alpha/shared` beats `alpha` + `shared` and
    // `archived-audit` beats `audit`.
    patterns.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));

    let mut collision = false;
    let mut cross_kind_ambiguous = false;
    for (needle, kind) in patterns {
        for (rel_start, rel_end) in find_bounded_matches(scan_text, &needle) {
            let start = scan_offset + rel_start;
            let end = scan_offset + rel_end;
            if occupied.iter().any(|&(s, e)| start < e && end > s) {
                continue;
            }
            if matches!(&kind, SpanMatch::Target(PlanTarget::Workstream(_))) {
                let explicit_ws = has_workstream_context(scan_text, rel_start, rel_end);
                if key_or_name_counts.contains_key(&needle) && !explicit_ws {
                    let after_trimmed = scan_text[rel_end..].trim_start();
                    let explicit_proj =
                        after_trimmed.starts_with("project") || after_trimmed.starts_with("项目");
                    if explicit_proj {
                        continue;
                    }
                    occupied.push((start, end));
                    cross_kind_ambiguous = true;
                    continue;
                }
                if !needle.contains('-') && !needle.contains('_') && !explicit_ws {
                    continue;
                }
            }
            if matches!(
                &kind,
                SpanMatch::Target(PlanTarget::Project(_)) | SpanMatch::SameNameCollision
            ) && is_followed_by_workstream_noun(&scan_text[rel_end..])
            {
                continue;
            }
            occupied.push((start, end));
            match &kind {
                SpanMatch::Target(t) => {
                    target_spans.push((start, end));
                    if !targets.contains(t) {
                        targets.push(t.clone());
                    }
                }
                SpanMatch::SameNameCollision => collision = true,
            }
        }
    }

    if collision || cross_kind_ambiguous {
        if !targets.is_empty() {
            return MentionExtraction {
                targets,
                ambiguity: None,
                is_multi_goal: true,
            };
        }
        let ambiguity = if cross_kind_ambiguous {
            (
                BlockReason::AmbiguousOwner,
                "ambiguous_project_or_workstream",
            )
        } else {
            (
                BlockReason::SameNameCollision,
                "same_name_project_collision",
            )
        };
        return MentionExtraction {
            targets,
            ambiguity: Some(ambiguity),
            is_multi_goal: false,
        };
    }

    let has_second_explicit_addr = explicit_addr.is_some_and(|(_, task)| {
        super::PATTERNS.into_iter().any(|(lead, marker, _)| {
            task.rsplit_once(marker.trim_end_matches(','))
                .is_some_and(|(before, _)| before.contains(lead))
        })
    });
    let has_unknown_conjunction = targets.len() == 1
        && (has_second_explicit_addr || has_coordinated_unknown_target(lower, &target_spans));

    if targets.len() >= 2 || has_unknown_conjunction {
        return MentionExtraction {
            targets,
            ambiguity: None,
            is_multi_goal: true,
        };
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
                let mut qualified = snapshot
                    .projects
                    .iter()
                    .filter(|p| path_ends_with_ci(&p.canonical_root_path, &clean));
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
