//! Pure Root planning proposal types, shipped P8 local-rule matcher,
//! bounded P9.2 candidate planner, fail-closed proposal validator, and
//! read-only shadow observer.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

use crate::{
    cli_bridge::{ProjectRecordDto, SavedGrantDto},
    desktop::delegation::dispatch,
    palette::Command,
    state::Store,
    work::{Choice, Destination},
};

#[cfg(test)]
mod baseline_tests;
pub(crate) mod candidate;
mod candidate_match;
mod candidate_text;
#[cfg(test)]
mod shadow_tests;

const MAX_SHADOW_OBSERVATIONS: usize = 32;

/// High-level action proposed for a single Root composer submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PlanAction {
    BypassExplicit,
    DirectAnswer,
    InspectProgress,
    ReuseLive,
    ResumeCheckpoint,
    StartNew,
    Clarify,
    HoldMultiGoal,
}

impl PlanAction {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::BypassExplicit => "bypass_explicit",
            Self::DirectAnswer => "direct_answer",
            Self::InspectProgress => "inspect_progress",
            Self::ReuseLive => "reuse_live",
            Self::ResumeCheckpoint => "resume_checkpoint",
            Self::StartNew => "start_new",
            Self::Clarify => "clarify",
            Self::HoldMultiGoal => "hold_multi_goal",
        }
    }
}

/// Canonical destination proposed by a Root planning evaluator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PlanTarget {
    Project(String),
    Workstream(String),
}

impl PlanTarget {
    pub(crate) fn as_wire_id(&self) -> String {
        match self {
            Self::Project(key) => format!("project:{key}"),
            Self::Workstream(name) => format!("workstream:{name}"),
        }
    }
}

/// Requested or effective filesystem access posture for a proposed action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanAccess {
    ReadOnly,
    ReadWrite,
}

impl PlanAccess {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReadWrite => "read_write",
        }
    }

    pub(crate) fn covers(self, requested: Self) -> bool {
        match (self, requested) {
            (Self::ReadWrite, _) => true,
            (Self::ReadOnly, Self::ReadOnly) => true,
            (Self::ReadOnly, Self::ReadWrite) => false,
        }
    }
}

/// Why human confirmation is still required before dispatching a valid proposal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfirmationReason {
    FreshFolderAccess,
    EscalateReadOnlyToWrite,
    CheckpointResumeReview,
}

/// Why a candidate cannot be dispatched without fresh user resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockReason {
    AttachmentsPresent,
    SameNameCollision,
    SimilarNames,
    AmbiguousOwner,
    UnknownTarget,
    StaleBinding,
    RevokedGrant,
    LeaseHeld,
    ArchivedWorkstream,
    StaleCheckpoint,
    OwnerUnavailable,
    MalformedProposal,
}

/// Strict separation between intent understanding and execution authority.
/// A candidate proposal never grants access; authority is evaluated separately.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProposalAuthority {
    NotRequired,
    CoveredBySavedGrant {
        grant_ref: String,
        effective_access: PlanAccess,
    },
    NeedsConfirmation(ConfirmationReason),
    Blocked(BlockReason),
}

impl ProposalAuthority {
    pub(crate) fn requires_confirmation(&self) -> bool {
        matches!(self, Self::NeedsConfirmation(_))
    }
}

/// Which stage produced the candidate proposal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanSource {
    ExplicitBypass,
    ExactFastPath,
    BoundedCandidatePlanner,
}

/// Bounded candidate proposal returned by the P9.2 planner and validated fail-closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CandidatePlan {
    pub(crate) action: PlanAction,
    pub(crate) target: Option<PlanTarget>,
    pub(crate) requested_access: Option<PlanAccess>,
    pub(crate) authority: ProposalAuthority,
    pub(crate) source: PlanSource,
    pub(crate) reason: &'static str,
    pub(crate) used_extra_model_call: bool,
}

/// Authorized project candidate visible to Root on the current Host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectCandidate {
    pub(crate) project_key: String,
    pub(crate) canonical_root_path: PathBuf,
    pub(crate) display_name: String,
    pub(crate) path_exists: Option<bool>,
    pub(crate) grant_ref: Option<String>,
    pub(crate) saved_access: Option<PlanAccess>,
    pub(crate) grant_revoked: bool,
}

impl ProjectCandidate {
    pub(crate) fn path_exists(&self) -> bool {
        self.path_exists
            .unwrap_or_else(|| self.canonical_root_path.is_dir())
    }
}

/// Why an indexed Workstream cannot currently be resumed or reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkstreamUnavailableReason {
    HeldByCron,
    Archived,
    StaleCheckpoint,
    OwnerUnavailable,
    Ambiguous,
}

impl WorkstreamUnavailableReason {
    pub(crate) fn as_block_reason(self) -> BlockReason {
        match self {
            Self::HeldByCron => BlockReason::LeaseHeld,
            Self::Archived => BlockReason::ArchivedWorkstream,
            Self::StaleCheckpoint => BlockReason::StaleCheckpoint,
            Self::OwnerUnavailable => BlockReason::OwnerUnavailable,
            Self::Ambiguous => BlockReason::AmbiguousOwner,
        }
    }
}

/// Authorized Workstream candidate visible to Root on the current Host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkstreamCandidate {
    pub(crate) name: String,
    pub(crate) kind: WorkstreamCandidateKind,
}

/// Current execution state of a named Workstream on the local Host boot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WorkstreamCandidateKind {
    Live,
    ResumableCheckpoint { checkpoint_sha256: String },
    Unavailable(WorkstreamUnavailableReason),
}

/// Pure, bounded snapshot of eligible candidates visible to Root on one boot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlanningSnapshot {
    pub(crate) boot_id: String,
    pub(crate) projects: Vec<ProjectCandidate>,
    pub(crate) workstreams: Vec<WorkstreamCandidate>,
    pub(crate) has_attachments: bool,
    pub(crate) steer: bool,
}

impl PlanningSnapshot {
    #[cfg(test)]
    pub(crate) fn from_inputs(
        boot_id: &str,
        projects: &[ProjectRecordDto],
        saved_grants: &[SavedGrantDto],
        work: &[Choice],
        has_attachments: bool,
        steer: bool,
    ) -> Self {
        Self::from_inputs_with_existence(
            boot_id,
            projects,
            saved_grants,
            work,
            None,
            has_attachments,
            steer,
        )
    }

    pub(crate) fn from_inputs_with_existence(
        boot_id: &str,
        projects: &[ProjectRecordDto],
        saved_grants: &[SavedGrantDto],
        work: &[Choice],
        cached_exists: Option<&HashMap<String, bool>>,
        has_attachments: bool,
        steer: bool,
    ) -> Self {
        let project_candidates = projects
            .iter()
            .map(|p| {
                let (saved_access, grant_revoked) = match p.grant_ref.as_deref() {
                    None => (None, false),
                    Some(grant_id) => {
                        let mut matches = saved_grants.iter().filter(|g| g.id == grant_id);
                        match (matches.next(), matches.next()) {
                            (Some(grant), None)
                                if !grant.revoked
                                    && grant.canonical_path == p.canonical_root_path =>
                            {
                                match parse_saved_grant_access(&grant.access) {
                                    Some(access) => (Some(access), false),
                                    None => (None, true),
                                }
                            }
                            _ => (None, true),
                        }
                    }
                };
                ProjectCandidate {
                    project_key: p.project_key.clone(),
                    canonical_root_path: p.canonical_root_path.clone(),
                    display_name: p.display_name(),
                    path_exists: cached_exists.and_then(|m| m.get(&p.project_key).copied()),
                    grant_ref: p.grant_ref.clone(),
                    saved_access,
                    grant_revoked,
                }
            })
            .collect();

        // Deduplicate catalog entries case-insensitively by stream name. Only exact
        // duplicates (same project, root_pid, case, and Destination) collapse; any
        // conflicting primary entries fail closed to sticky `Ambiguous`.
        let mut by_name: BTreeMap<String, (String, u64, Destination, WorkstreamCandidate)> =
            BTreeMap::new();
        for choice in work.iter().filter(|w| w.root.boot_id == boot_id) {
            let kind = match &choice.destination {
                Destination::Focus { .. } => WorkstreamCandidateKind::Live,
                Destination::Resume(sha) => WorkstreamCandidateKind::ResumableCheckpoint {
                    checkpoint_sha256: sha.clone(),
                },
                Destination::Inspect(label) => {
                    let lower = label.to_ascii_lowercase();
                    let reason = if lower.contains("cron")
                        || lower.contains("held")
                        || lower.contains("in use")
                        || lower.contains("elsewhere")
                        || lower.contains("lease")
                    {
                        WorkstreamUnavailableReason::HeldByCron
                    } else if lower.contains("archived") {
                        WorkstreamUnavailableReason::Archived
                    } else if lower.contains("owner") {
                        WorkstreamUnavailableReason::OwnerUnavailable
                    } else {
                        WorkstreamUnavailableReason::StaleCheckpoint
                    };
                    WorkstreamCandidateKind::Unavailable(reason)
                }
                Destination::FromResult(_) | Destination::Fork(_) => continue,
            };
            let key = choice.name.to_ascii_lowercase();
            let candidate = WorkstreamCandidate {
                name: choice.name.clone(),
                kind,
            };
            match by_name.get_mut(&key) {
                None => {
                    by_name.insert(
                        key,
                        (
                            choice.root.project_key.clone(),
                            choice.root.root_pid,
                            choice.destination.clone(),
                            candidate,
                        ),
                    );
                }
                Some((existing_project, existing_pid, existing_dest, existing)) => {
                    if matches!(
                        existing.kind,
                        WorkstreamCandidateKind::Unavailable(
                            WorkstreamUnavailableReason::Ambiguous
                        )
                    ) {
                        continue;
                    }
                    if *existing_project != choice.root.project_key
                        || *existing_pid != choice.root.root_pid
                        || existing.name != choice.name
                        || *existing_dest != choice.destination
                    {
                        existing.kind = WorkstreamCandidateKind::Unavailable(
                            WorkstreamUnavailableReason::Ambiguous,
                        );
                    }
                }
            }
        }

        Self {
            boot_id: boot_id.to_owned(),
            projects: project_candidates,
            workstreams: by_name.into_values().map(|(_, _, _, c)| c).collect(),
            has_attachments,
            steer,
        }
    }

    pub(crate) fn project(&self, key: &str) -> Option<&ProjectCandidate> {
        self.projects.iter().find(|p| p.project_key == key)
    }

    pub(crate) fn workstream(&self, name: &str) -> Option<&WorkstreamCandidate> {
        self.workstreams
            .iter()
            .find(|w| w.name.eq_ignore_ascii_case(name))
    }
}

fn parse_saved_grant_access(raw: &str) -> Option<PlanAccess> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "read_write" | "read-write" | "rw" => Some(PlanAccess::ReadWrite),
        "read_only" | "read-only" | "ro" => Some(PlanAccess::ReadOnly),
        _ => None,
    }
}

fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Fail-closed proposal validator.
///
/// Revalidates every candidate target, state, binding and saved-grant boundary
/// against `snapshot`. An unknown candidate, malformed proposal, stale binding,
/// revoked grant, held lease or insufficient read-only grant can never produce
/// an authorized launch.
pub(crate) fn validate_proposal(
    snapshot: &PlanningSnapshot,
    proposal: CandidatePlan,
) -> CandidatePlan {
    let blocked = |reason: BlockReason, label: &'static str| CandidatePlan {
        action: PlanAction::Clarify,
        target: None,
        requested_access: None,
        authority: ProposalAuthority::Blocked(reason),
        source: proposal.source,
        reason: label,
        used_extra_model_call: proposal.used_extra_model_call,
    };

    if snapshot.steer {
        return CandidatePlan {
            action: PlanAction::BypassExplicit,
            target: None,
            requested_access: None,
            authority: ProposalAuthority::NotRequired,
            source: PlanSource::ExplicitBypass,
            reason: "explicit_override_or_steer",
            used_extra_model_call: proposal.used_extra_model_call,
        };
    }

    if snapshot.has_attachments
        && (matches!(
            proposal.action,
            PlanAction::ReuseLive | PlanAction::ResumeCheckpoint | PlanAction::StartNew
        ) || (proposal.action == PlanAction::Clarify
            && matches!(proposal.authority, ProposalAuthority::NeedsConfirmation(_))))
    {
        return blocked(BlockReason::AttachmentsPresent, "attachments_present");
    }

    match proposal.action {
        PlanAction::BypassExplicit | PlanAction::DirectAnswer | PlanAction::HoldMultiGoal => {
            CandidatePlan {
                target: None,
                requested_access: None,
                authority: ProposalAuthority::NotRequired,
                ..proposal
            }
        }
        PlanAction::Clarify => match proposal.authority {
            ProposalAuthority::Blocked(_) => {
                let canonical_target = match proposal.target.as_ref() {
                    None => None,
                    Some(PlanTarget::Project(key)) if snapshot.project(key).is_some() => {
                        Some(PlanTarget::Project(key.clone()))
                    }
                    Some(PlanTarget::Workstream(name)) => match snapshot.workstream(name) {
                        Some(ws) => Some(PlanTarget::Workstream(ws.name.clone())),
                        None => {
                            return blocked(BlockReason::UnknownTarget, "unknown_clarify_target");
                        }
                    },
                    _ => return blocked(BlockReason::UnknownTarget, "unknown_clarify_target"),
                };
                CandidatePlan {
                    target: canonical_target,
                    requested_access: None,
                    ..proposal
                }
            }
            ProposalAuthority::NeedsConfirmation(reason) => match reason {
                ConfirmationReason::EscalateReadOnlyToWrite => {
                    let Some(PlanTarget::Project(key)) = proposal.target.as_ref() else {
                        return blocked(
                            BlockReason::MalformedProposal,
                            "escalate_missing_project_target",
                        );
                    };
                    let Some(project) = snapshot.project(key) else {
                        return blocked(BlockReason::UnknownTarget, "unknown_clarify_target");
                    };
                    if !project.path_exists() {
                        return blocked(BlockReason::StaleBinding, "project_directory_missing");
                    }
                    if project.grant_ref.is_some()
                        && (project.grant_revoked || project.saved_access.is_none())
                    {
                        return blocked(
                            BlockReason::RevokedGrant,
                            "saved_grant_revoked_or_missing",
                        );
                    }
                    if project.saved_access != Some(PlanAccess::ReadOnly)
                        || proposal.requested_access != Some(PlanAccess::ReadWrite)
                    {
                        return blocked(
                            BlockReason::MalformedProposal,
                            "invalid_read_only_escalation",
                        );
                    }
                    proposal
                }
                ConfirmationReason::FreshFolderAccess => {
                    let Some(PlanTarget::Project(key)) = proposal.target.as_ref() else {
                        return blocked(
                            BlockReason::MalformedProposal,
                            "fresh_access_missing_project",
                        );
                    };
                    let Some(project) = snapshot.project(key) else {
                        return blocked(BlockReason::UnknownTarget, "unknown_clarify_target");
                    };
                    if proposal.requested_access.is_none() {
                        return blocked(
                            BlockReason::MalformedProposal,
                            "fresh_access_missing_requested_access",
                        );
                    }
                    if !project.path_exists() {
                        return blocked(BlockReason::StaleBinding, "project_directory_missing");
                    }
                    if project.grant_ref.is_some() {
                        return if project.grant_revoked || project.saved_access.is_none() {
                            blocked(BlockReason::RevokedGrant, "saved_grant_revoked_or_missing")
                        } else {
                            blocked(
                                BlockReason::MalformedProposal,
                                "fresh_access_with_saved_grant",
                            )
                        };
                    }
                    proposal
                }
                ConfirmationReason::CheckpointResumeReview => {
                    let Some(PlanTarget::Workstream(name)) = proposal.target.as_ref() else {
                        return blocked(
                            BlockReason::MalformedProposal,
                            "checkpoint_review_missing_stream",
                        );
                    };
                    let Some(ws) = snapshot.workstream(name) else {
                        return blocked(BlockReason::UnknownTarget, "unknown_clarify_target");
                    };
                    if proposal.requested_access != Some(PlanAccess::ReadOnly) {
                        return blocked(
                            BlockReason::MalformedProposal,
                            "checkpoint_review_requires_read_only",
                        );
                    }
                    match &ws.kind {
                        WorkstreamCandidateKind::ResumableCheckpoint { checkpoint_sha256 }
                            if is_valid_sha256_hex(checkpoint_sha256) =>
                        {
                            CandidatePlan {
                                target: Some(PlanTarget::Workstream(ws.name.clone())),
                                requested_access: Some(PlanAccess::ReadOnly),
                                ..proposal
                            }
                        }
                        WorkstreamCandidateKind::ResumableCheckpoint { .. } => {
                            blocked(BlockReason::StaleCheckpoint, "invalid_checkpoint_digest")
                        }
                        WorkstreamCandidateKind::Unavailable(reason) => {
                            blocked(reason.as_block_reason(), "workstream_unavailable")
                        }
                        WorkstreamCandidateKind::Live => {
                            blocked(BlockReason::MalformedProposal, "checkpoint_review_on_live")
                        }
                    }
                }
            },
            _ => blocked(BlockReason::MalformedProposal, "clarify_without_reason"),
        },
        PlanAction::InspectProgress => {
            let canonical_target = match proposal.target.as_ref() {
                Some(PlanTarget::Project(key)) if snapshot.project(key).is_some() => {
                    Some(PlanTarget::Project(key.clone()))
                }
                Some(PlanTarget::Workstream(name)) => {
                    let Some(ws) = snapshot.workstream(name) else {
                        return blocked(BlockReason::UnknownTarget, "unknown_inspect_target");
                    };
                    if matches!(
                        ws.kind,
                        WorkstreamCandidateKind::Unavailable(
                            WorkstreamUnavailableReason::Ambiguous
                        )
                    ) {
                        return blocked(BlockReason::AmbiguousOwner, "ambiguous_workstream_target");
                    }
                    Some(PlanTarget::Workstream(ws.name.clone()))
                }
                _ => return blocked(BlockReason::UnknownTarget, "unknown_inspect_target"),
            };
            CandidatePlan {
                target: canonical_target,
                requested_access: Some(PlanAccess::ReadOnly),
                authority: ProposalAuthority::NotRequired,
                ..proposal
            }
        }
        PlanAction::ReuseLive => {
            let Some(PlanTarget::Workstream(name)) = proposal.target.as_ref() else {
                return blocked(BlockReason::MalformedProposal, "reuse_live_missing_stream");
            };
            let Some(ws) = snapshot.workstream(name) else {
                return blocked(BlockReason::UnknownTarget, "unknown_live_workstream");
            };
            if !matches!(ws.kind, WorkstreamCandidateKind::Live) {
                return blocked(BlockReason::OwnerUnavailable, "workstream_not_live");
            }
            CandidatePlan {
                target: Some(PlanTarget::Workstream(ws.name.clone())),
                requested_access: None,
                authority: ProposalAuthority::NotRequired,
                ..proposal
            }
        }
        PlanAction::ResumeCheckpoint => {
            let Some(PlanTarget::Workstream(name)) = proposal.target.as_ref() else {
                return blocked(BlockReason::MalformedProposal, "resume_missing_stream");
            };
            let Some(ws) = snapshot.workstream(name) else {
                return blocked(BlockReason::UnknownTarget, "unknown_checkpoint_workstream");
            };
            match &ws.kind {
                WorkstreamCandidateKind::ResumableCheckpoint { checkpoint_sha256 }
                    if is_valid_sha256_hex(checkpoint_sha256) =>
                {
                    CandidatePlan {
                        target: Some(PlanTarget::Workstream(ws.name.clone())),
                        requested_access: Some(PlanAccess::ReadOnly),
                        authority: ProposalAuthority::NeedsConfirmation(
                            ConfirmationReason::CheckpointResumeReview,
                        ),
                        ..proposal
                    }
                }
                WorkstreamCandidateKind::Live => {
                    blocked(BlockReason::OwnerUnavailable, "checkpoint_is_live")
                }
                WorkstreamCandidateKind::Unavailable(reason) => {
                    blocked(reason.as_block_reason(), "workstream_not_resumable")
                }
                WorkstreamCandidateKind::ResumableCheckpoint { .. } => {
                    blocked(BlockReason::StaleCheckpoint, "invalid_checkpoint_digest")
                }
            }
        }
        PlanAction::StartNew => {
            let Some(PlanTarget::Project(key)) = proposal.target.as_ref() else {
                return blocked(BlockReason::MalformedProposal, "start_new_missing_project");
            };
            let Some(project) = snapshot.project(key) else {
                return blocked(BlockReason::UnknownTarget, "unknown_project_target");
            };
            if !project.path_exists() {
                return blocked(BlockReason::StaleBinding, "stale_project_binding");
            }
            if project.grant_revoked {
                return blocked(BlockReason::RevokedGrant, "revoked_project_grant");
            }
            let Some(requested) = proposal.requested_access else {
                return blocked(BlockReason::MalformedProposal, "start_new_missing_access");
            };
            match (&project.grant_ref, project.saved_access) {
                (Some(grant_ref), Some(saved_access)) => {
                    if saved_access.covers(requested) {
                        CandidatePlan {
                            target: Some(PlanTarget::Project(project.project_key.clone())),
                            requested_access: Some(requested),
                            authority: ProposalAuthority::CoveredBySavedGrant {
                                grant_ref: grant_ref.clone(),
                                effective_access: requested,
                            },
                            ..proposal
                        }
                    } else {
                        CandidatePlan {
                            action: PlanAction::Clarify,
                            target: Some(PlanTarget::Project(project.project_key.clone())),
                            requested_access: Some(requested),
                            authority: ProposalAuthority::NeedsConfirmation(
                                ConfirmationReason::EscalateReadOnlyToWrite,
                            ),
                            source: proposal.source,
                            reason: "saved_grant_read_only_for_write",
                            used_extra_model_call: proposal.used_extra_model_call,
                        }
                    }
                }
                (Some(_), None) => blocked(BlockReason::RevokedGrant, "missing_saved_grant_record"),
                (None, _) => CandidatePlan {
                    target: Some(PlanTarget::Project(project.project_key.clone())),
                    requested_access: Some(requested),
                    authority: ProposalAuthority::NeedsConfirmation(
                        ConfirmationReason::FreshFolderAccess,
                    ),
                    ..proposal
                },
            }
        }
    }
}

/// Side-effect-free paired record contrasting shipped P8 rules against the P9.2
/// bounded candidate planner on the exact same Root input and snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShadowComparison {
    pub(crate) boot_id: String,
    pub(crate) current_action: PlanAction,
    pub(crate) current_target: Option<PlanTarget>,
    pub(crate) candidate: CandidatePlan,
    pub(crate) agreed: bool,
}

/// Evaluate the shipped P8 rules and bounded P9.2 candidate planner in read-only
/// shadow mode without dispatching work, mutating projects, or requesting grants.
pub(crate) fn observe_shadow(store: Store, draft: &str, steer: bool) -> Option<ShadowComparison> {
    let boot = dispatch::root(store)?;
    let comparison = if is_explicit_bypass(draft, steer) {
        let candidate = CandidatePlan {
            action: PlanAction::BypassExplicit,
            target: None,
            requested_access: None,
            authority: ProposalAuthority::NotRequired,
            source: PlanSource::ExplicitBypass,
            reason: "explicit_override_or_steer",
            used_extra_model_call: false,
        };
        ShadowComparison {
            boot_id: boot,
            current_action: PlanAction::BypassExplicit,
            current_target: None,
            candidate,
            agreed: true,
        }
    } else {
        let scope = crate::canvas::live_scope_key(store);
        let has_attachments = !store.mount_chips.with_untracked(Vec::is_empty)
            || store.composer_chips.with_untracked(|c| c.has_any(&scope));
        let work: Vec<_> = store.instances.with_untracked(|list| {
            list.iter()
                .find(|i| i.key() == boot)
                .map(|i| i.snap.work.clone())
                .unwrap_or_default()
        });
        let projects = store.projects.with_untracked(Clone::clone);
        let grants = store.saved_grants.with_untracked(Clone::clone);
        let cached_exists = store.desktop.project_paths_exist.get();
        let current =
            evaluate_current_rules(draft, steer, has_attachments, &boot, &projects, &work);
        let (current_action, current_target) = current.action_and_target();
        let snapshot = PlanningSnapshot::from_inputs_with_existence(
            &boot,
            &projects,
            &grants,
            &work,
            (!cached_exists.is_empty()).then_some(&cached_exists),
            has_attachments,
            steer,
        );
        let candidate = candidate::evaluate_candidate(&snapshot, draft);
        let agreed = current_action == candidate.action && current_target == candidate.target;
        ShadowComparison {
            boot_id: boot,
            current_action,
            current_target,
            candidate,
            agreed,
        }
    };
    tracing::debug!(
        boot_id = %comparison.boot_id,
        current_action = comparison.current_action.as_str(),
        current_target = ?comparison.current_target.as_ref().map(PlanTarget::as_wire_id),
        candidate_action = comparison.candidate.action.as_str(),
        candidate_target = ?comparison.candidate.target.as_ref().map(PlanTarget::as_wire_id),
        candidate_access = ?comparison.candidate.requested_access.map(PlanAccess::as_str),
        requires_confirmation = comparison.candidate.authority.requires_confirmation(),
        candidate_source = ?comparison.candidate.source,
        candidate_reason = comparison.candidate.reason,
        used_extra_model_call = comparison.candidate.used_extra_model_call,
        agreed = comparison.agreed,
        "root_planning_shadow_comparison"
    );
    store.desktop.shadow_plans.with(|log| {
        if log.len() >= MAX_SHADOW_OBSERVATIONS {
            log.pop_front();
        }
        log.push_back(comparison.clone());
    });
    Some(comparison)
}

/// Concrete outcome of the shipped P8 local natural-language address rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CurrentRuleOutcome {
    BypassExplicit,
    DirectAnswer,
    HoldAttachments,
    HoldUnresolved,
    StartProject {
        boot: String,
        project_key: String,
        directory: PathBuf,
    },
    ResumeWork(Box<Choice>),
}

impl CurrentRuleOutcome {
    pub(crate) fn into_command(self) -> Option<Command> {
        match self {
            Self::StartProject {
                boot,
                project_key,
                directory,
            } => Some(Command::StartProject(boot, project_key, directory)),
            Self::ResumeWork(work) => Some(Command::Work(work)),
            Self::BypassExplicit
            | Self::DirectAnswer
            | Self::HoldAttachments
            | Self::HoldUnresolved => None,
        }
    }

    pub(crate) fn action_and_target(&self) -> (PlanAction, Option<PlanTarget>) {
        match self {
            Self::BypassExplicit => (PlanAction::BypassExplicit, None),
            Self::DirectAnswer => (PlanAction::DirectAnswer, None),
            Self::HoldAttachments | Self::HoldUnresolved => (PlanAction::Clarify, None),
            Self::StartProject { project_key, .. } => (
                PlanAction::StartNew,
                Some(PlanTarget::Project(project_key.clone())),
            ),
            Self::ResumeWork(work) => (
                PlanAction::ResumeCheckpoint,
                Some(PlanTarget::Workstream(work.name.clone())),
            ),
        }
    }
}

// Only an addressed request can open a review. Never mine model output or
// the conversation history for a destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Address<'a> {
    Project(&'a str),
    Stream(&'a str),
}

pub(super) const PATTERNS: [(&str, &str, bool); 5] = [
    ("在", "项目", false),
    ("让", "项目", false),
    ("继续", "工作流", true),
    ("in ", " project,", false),
    ("continue ", " workstream,", true),
];

pub(super) fn address(text: &str) -> Option<(Address<'_>, &str)> {
    let text = text.trim_start();
    let text = text
        .strip_prefix("请帮我")
        .or_else(|| text.strip_prefix("帮我"))
        .or_else(|| text.strip_prefix("请"))
        .or_else(|| text.strip_prefix("please "))
        .unwrap_or(text)
        .trim_start();
    for (lead, marker, stream) in PATTERNS {
        let Some(body) = text.strip_prefix(lead) else {
            continue;
        };
        let (name, task) = body
            .strip_prefix("the ")
            .unwrap_or(body)
            .split_once(marker)?;
        let name = name.trim();
        let task = task.trim_start_matches(['中', '里', ' ', '，', ',', '：', ':']);
        if name.is_empty()
            || task.is_empty()
            || ["不要", "别", "do not ", "don't "]
                .iter()
                .any(|v| task.starts_with(v))
        {
            return None;
        }
        let owner = if stream {
            Address::Stream(name)
        } else {
            Address::Project(name)
        };
        return Some((owner, task));
    }
    None
}

pub(crate) fn has_explicit_address(draft: &str) -> bool {
    address(&draft.to_ascii_lowercase()).is_some()
}

pub(crate) fn is_explicit_bypass(draft: &str, steer: bool) -> bool {
    if steer {
        return true;
    }
    let trimmed = draft.trim_start();
    trimmed.starts_with('!')
        || trimmed.starts_with(':')
        || crate::canvas::is_composer_command(draft)
}

/// Evaluate the shipped P8 local-rule matcher against a pure candidate snapshot.
pub(crate) fn evaluate_current_rules(
    draft: &str,
    steer: bool,
    has_attachments: bool,
    boot: &str,
    projects: &[ProjectRecordDto],
    work: &[Choice],
) -> CurrentRuleOutcome {
    if is_explicit_bypass(draft, steer) {
        return CurrentRuleOutcome::BypassExplicit;
    }
    let text = draft.to_ascii_lowercase();
    let Some((owner, task)) = address(&text) else {
        return CurrentRuleOutcome::DirectAnswer;
    };
    if has_attachments {
        return CurrentRuleOutcome::HoldAttachments;
    }
    // A second address can belong to either kind of owner, including
    // one missing from this Host. Never send both tasks to the first.
    if PATTERNS.into_iter().any(|(lead, marker, _)| {
        task.rsplit_once(marker.trim_end_matches(','))
            .is_some_and(|(before, _)| before.contains(lead))
    }) {
        return CurrentRuleOutcome::HoldUnresolved;
    }
    match owner {
        Address::Project(name) => {
            let mut matches = projects.iter().filter(|p| {
                p.canonical_root_path
                    .to_str()
                    .is_some_and(|path| Path::new(&path.to_ascii_lowercase()).ends_with(name))
            });
            let Some(p) = matches.next() else {
                return CurrentRuleOutcome::HoldUnresolved;
            };
            if matches.next().is_some()
                || p.grant_ref.is_some()
                || projects.iter().any(|other| {
                    if other == p {
                        return false;
                    }
                    let label = other.display_name().to_ascii_lowercase();
                    task.match_indices(&label).any(|(i, _)| {
                        let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
                        !task[..i].ends_with(word) && !task[i + label.len()..].starts_with(word)
                    })
                })
            {
                return CurrentRuleOutcome::HoldUnresolved;
            }
            CurrentRuleOutcome::StartProject {
                boot: boot.to_owned(),
                project_key: p.project_key.clone(),
                directory: p.canonical_root_path.clone(),
            }
        }
        Address::Stream(name) => {
            let mut choices = work.iter().filter(|w| {
                w.name.eq_ignore_ascii_case(name)
                    && w.root.boot_id == boot
                    && matches!(w.destination, Destination::Resume(_))
            });
            let Some(choice) = choices.next() else {
                return CurrentRuleOutcome::HoldUnresolved;
            };
            if choices.next().is_some() {
                return CurrentRuleOutcome::HoldUnresolved;
            }
            CurrentRuleOutcome::ResumeWork(Box::new(choice.clone()))
        }
    }
}
