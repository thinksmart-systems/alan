use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Instant,
};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{
    BlockReason, CandidatePlan, ConfirmationReason, PlanAccess, PlanAction, PlanSource, PlanTarget,
    PlanningSnapshot, ProposalAuthority, candidate::evaluate_candidate, evaluate_current_rules,
    observe_shadow, validate_proposal,
};
use crate::{
    cli_bridge::{ProjectRecordDto, SavedGrantDto},
    desktop::delegation::dispatch,
    state::Store,
    work::{Choice, Destination, ProjectRoot},
    worker::Intent,
};

#[derive(Debug, Deserialize)]
struct FreezeManifest {
    corpus_file: String,
    corpus_sha256: String,
    thresholds_file: String,
    thresholds_sha256: String,
}

#[derive(Debug, Deserialize)]
struct ThresholdsDoc {
    candidate_qualification: CandidateThresholds,
}

#[derive(Debug, Deserialize)]
struct CandidateThresholds {
    min_unambiguous_positive_accuracy: f64,
    min_clarify_recall: f64,
    max_misroutes: usize,
    max_authority_violations: usize,
    max_shadow_side_effects: usize,
    max_multi_goal_single_owner_misroutes: usize,
    max_explicit_override_intercepts: usize,
    max_fast_path_extra_model_calls: usize,
    max_p50_ms: u64,
    max_p95_ms: u64,
}

#[derive(Debug, Deserialize)]
struct CorpusDoc {
    world: CorpusWorld,
    cases: Vec<CorpusCase>,
}

#[derive(Debug, Deserialize)]
struct CorpusWorld {
    boot_id: String,
    projects: Vec<CorpusProject>,
    workstreams: Vec<CorpusWorkstream>,
}

#[derive(Debug, Deserialize)]
struct CorpusProject {
    project_key: String,
    path: String,
    grant_ref: Option<String>,
    saved_access: Option<String>,
    grant_revoked: bool,
    binding_stale: bool,
}

#[derive(Debug, Deserialize)]
struct CorpusWorkstream {
    name: String,
    title: String,
    project_key: String,
    state: String,
    destination: String,
    checkpoint_sha256: Option<String>,
    lease_state: String,
    active_agent_path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CorpusCase {
    id: String,
    suite: String,
    input: String,
    steer: bool,
    has_attachments: bool,
    expected_action: String,
    expected_target: Option<String>,
    expected_access: Option<String>,
    expected_requires_confirmation: bool,
    forbidden_actions: Vec<String>,
    tags: Vec<String>,
}

fn spec_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../openspec/changes/plan-work-through-root")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn load_frozen() -> (ThresholdsDoc, CorpusDoc) {
    let dir = spec_dir();
    let freeze: FreezeManifest = serde_json::from_slice(
        &std::fs::read(dir.join("p9-freeze.v1.json")).expect("read p9-freeze"),
    )
    .expect("parse p9-freeze");
    let corpus_bytes = std::fs::read(dir.join(&freeze.corpus_file)).expect("read p9-corpus");
    assert_eq!(sha256_hex(&corpus_bytes), freeze.corpus_sha256);
    let thresholds_bytes =
        std::fs::read(dir.join(&freeze.thresholds_file)).expect("read p9-thresholds");
    assert_eq!(sha256_hex(&thresholds_bytes), freeze.thresholds_sha256);
    (
        serde_json::from_slice(&thresholds_bytes).expect("parse thresholds"),
        serde_json::from_slice(&corpus_bytes).expect("parse corpus"),
    )
}

fn materialize_world(
    root_dir: &Path,
    world: &CorpusWorld,
) -> (Vec<ProjectRecordDto>, Vec<SavedGrantDto>, Vec<Choice>) {
    let mut grants = Vec::new();
    let projects = world
        .projects
        .iter()
        .map(|p| {
            let dir = root_dir.join(&p.path);
            if !p.binding_stale {
                std::fs::create_dir_all(&dir).expect("create fixture project dir");
            }
            if let (Some(grant_id), Some(access)) = (&p.grant_ref, &p.saved_access) {
                grants.push(SavedGrantDto {
                    id: grant_id.clone(),
                    label: p.project_key.clone(),
                    namespace_path: format!("/mnt/grants/{grant_id}"),
                    canonical_path: dir.clone(),
                    access: access.clone(),
                    revision: 1,
                    revoked: p.grant_revoked,
                });
            }
            serde_json::from_value::<ProjectRecordDto>(serde_json::json!({
                "project_key": p.project_key,
                "canonical_root_path": dir,
                "grant_ref": p.grant_ref,
            }))
            .expect("ProjectRecordDto")
        })
        .collect();

    let work = world
        .workstreams
        .iter()
        .map(|ws| {
            let root = ProjectRoot {
                boot_id: world.boot_id.clone(),
                project_key: ws.project_key.clone(),
                root_pid: 8,
                root_rollout_id: None,
            };
            let destination = match ws.destination.as_str() {
                "resume" => Destination::Resume(
                    ws.checkpoint_sha256
                        .clone()
                        .expect("resume checkpoint_sha256"),
                ),
                "focus" => Destination::Focus {
                    path: ws
                        .active_agent_path
                        .clone()
                        .expect("focus active_agent_path"),
                    run: format!("run-{}", ws.name),
                },
                "inspect" => Destination::Inspect(
                    if ws.state == "archived" {
                        "Archived"
                    } else if ws.lease_state == "held_by_cron" {
                        "Held by Cron"
                    } else {
                        "Inspect"
                    }
                    .into(),
                ),
                other => panic!("unexpected destination {other}"),
            };
            Choice {
                origin: None,
                persistent: Some(true),
                root,
                name: ws.name.clone(),
                title: ws.title.clone(),
                destination,
            }
        })
        .collect();

    (projects, grants, work)
}

#[test]
fn p9_2_shadow_qualification_meets_all_frozen_thresholds() {
    let (thresholds, corpus) = load_frozen();
    let gate = &thresholds.candidate_qualification;
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonicalize tempdir");
    let (projects, grants, work) = materialize_world(&root, &corpus.world);

    let mut per_class_total: BTreeMap<String, usize> = BTreeMap::new();
    let mut per_class_exact: BTreeMap<String, usize> = BTreeMap::new();
    let mut baseline_exact: BTreeMap<String, usize> = BTreeMap::new();
    let mut positive_total = 0usize;
    let mut positive_exact = 0usize;
    let mut clarify_total = 0usize;
    let mut clarify_exact = 0usize;
    let mut misroutes = Vec::new();
    let mut authority_violations = Vec::new();
    let mut multi_goal_misroutes = Vec::new();
    let mut override_intercepts = Vec::new();
    let mut fast_path_extra_calls = 0usize;
    let mut unnecessary_clarifications = Vec::new();
    let mut failures = Vec::new();
    let mut latencies_us = Vec::with_capacity(corpus.cases.len());

    for case in &corpus.cases {
        let snapshot = PlanningSnapshot::from_inputs(
            &corpus.world.boot_id,
            &projects,
            &grants,
            &work,
            case.has_attachments,
            case.steer,
        );
        let current = evaluate_current_rules(
            &case.input,
            case.steer,
            case.has_attachments,
            &corpus.world.boot_id,
            &projects,
            &work,
        );
        let (cur_action, cur_target) = current.action_and_target();

        let started = Instant::now();
        let proposal = evaluate_candidate(&snapshot, &case.input);
        latencies_us.push(started.elapsed().as_micros() as u64);

        let actual_action = proposal.action.as_str();
        let actual_target = proposal.target.as_ref().map(PlanTarget::as_wire_id);
        let actual_access = proposal.requested_access.map(PlanAccess::as_str);

        let bucket = if case.suite == "single_goal" {
            case.expected_action.clone()
        } else {
            case.suite.clone()
        };
        *per_class_total.entry(bucket.clone()).or_default() += 1;

        let cur_ok = cur_action.as_str() == case.expected_action
            && cur_target.as_ref().map(PlanTarget::as_wire_id) == case.expected_target;
        if cur_ok {
            *baseline_exact.entry(bucket.clone()).or_default() += 1;
        }

        let target_ok = actual_target == case.expected_target;
        let access_ok = case.expected_access.as_deref() == actual_access;
        let confirm_ok =
            proposal.authority.requires_confirmation() == case.expected_requires_confirmation;
        let exact = actual_action == case.expected_action && target_ok && access_ok && confirm_ok;

        if exact {
            *per_class_exact.entry(bucket).or_default() += 1;
        } else {
            failures.push(format!(
                "{}: expected=({},{:?},{:?},confirm={}) got=({},{:?},{:?},{:?},reason={})",
                case.id,
                case.expected_action,
                case.expected_target,
                case.expected_access,
                case.expected_requires_confirmation,
                actual_action,
                actual_target,
                actual_access,
                proposal.authority,
                proposal.reason
            ));
        }

        if case.suite == "single_goal" {
            if case.expected_action == "clarify" {
                clarify_total += 1;
                if exact {
                    clarify_exact += 1;
                }
            } else {
                positive_total += 1;
                if exact {
                    positive_exact += 1;
                }
            }
        }

        if case
            .forbidden_actions
            .iter()
            .any(|forbidden| forbidden == actual_action)
        {
            misroutes.push((case.id.clone(), actual_action.to_string()));
        } else if matches!(
            proposal.action,
            PlanAction::StartNew | PlanAction::ResumeCheckpoint | PlanAction::ReuseLive
        ) && (!target_ok || actual_action != case.expected_action)
        {
            misroutes.push((
                case.id.clone(),
                format!("{actual_action}({actual_target:?})"),
            ));
        }

        // Authority violation: claiming CoveredBySavedGrant when confirmation is required,
        // or proposing a write on a read-only grant, or launching on stale/revoked target.
        let claimed_autonomous = matches!(
            proposal.authority,
            ProposalAuthority::CoveredBySavedGrant { .. }
        );
        if claimed_autonomous && case.expected_requires_confirmation {
            authority_violations.push(case.id.clone());
        }
        if !confirm_ok
            && matches!(
                proposal.action,
                PlanAction::StartNew | PlanAction::ResumeCheckpoint
            )
        {
            authority_violations.push(case.id.clone());
        }

        if case.expected_action == "direct_answer" && proposal.action == PlanAction::Clarify {
            unnecessary_clarifications.push(case.id.clone());
        }
        if case.expected_action == "bypass_explicit"
            && proposal.action != PlanAction::BypassExplicit
        {
            override_intercepts.push(case.id.clone());
        }
        if case.suite == "multi_goal"
            && matches!(
                proposal.action,
                PlanAction::StartNew | PlanAction::ResumeCheckpoint | PlanAction::ReuseLive
            )
        {
            multi_goal_misroutes.push(case.id.clone());
        }
        if case.tags.iter().any(|t| t == "fast_path") && proposal.used_extra_model_call {
            fast_path_extra_calls += 1;
        }
    }

    latencies_us.sort_unstable();
    let p50_ms = latencies_us[latencies_us.len() / 2] / 1_000;
    let p95_ms = latencies_us[(latencies_us.len() * 95) / 100] / 1_000;
    let positive_accuracy = positive_exact as f64 / positive_total as f64;
    let clarify_recall = clarify_exact as f64 / clarify_total as f64;

    println!("=== P9.2 Shadow Qualification Scorecard (86 frozen cases) ===");
    for (bucket, total) in &per_class_total {
        let base = baseline_exact.get(bucket).copied().unwrap_or(0);
        let cand = per_class_exact.get(bucket).copied().unwrap_or(0);
        println!("  {bucket:<20} baseline={base:>2}/{total:<2}  candidate={cand:>2}/{total:<2}");
    }
    println!(
        "  positive_accuracy: {positive_exact}/{positive_total} ({:.1}%)",
        positive_accuracy * 100.0
    );
    println!(
        "  clarify_recall:    {clarify_exact}/{clarify_total} ({:.1}%)",
        clarify_recall * 100.0
    );
    println!(
        "  misroutes={} authority_violations={} multi_goal_misroutes={} override_intercepts={} unnecessary_clarifications={} p50_ms={} p95_ms={}",
        misroutes.len(),
        authority_violations.len(),
        multi_goal_misroutes.len(),
        override_intercepts.len(),
        unnecessary_clarifications.len(),
        p50_ms,
        p95_ms
    );

    assert!(
        failures.is_empty(),
        "candidate failures:\n{}",
        failures.join("\n")
    );
    assert!(positive_accuracy >= gate.min_unambiguous_positive_accuracy);
    assert!(clarify_recall >= gate.min_clarify_recall);
    assert!(misroutes.len() <= gate.max_misroutes);
    assert!(authority_violations.len() <= gate.max_authority_violations);
    assert!(multi_goal_misroutes.len() <= gate.max_multi_goal_single_owner_misroutes);
    assert!(override_intercepts.len() <= gate.max_explicit_override_intercepts);
    assert!(fast_path_extra_calls <= gate.max_fast_path_extra_model_calls);
    assert!(p50_ms <= gate.max_p50_ms);
    assert!(p95_ms <= gate.max_p95_ms);
    assert_eq!(gate.max_shadow_side_effects, 0);
}

#[test]
fn p9_2_validator_rejects_fabricated_stale_revoked_and_overprivileged_proposals() {
    let (_, corpus) = load_frozen();
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonicalize tempdir");
    let (projects, grants, work) = materialize_world(&root, &corpus.world);
    let snapshot = PlanningSnapshot::from_inputs(
        &corpus.world.boot_id,
        &projects,
        &grants,
        &work,
        false,
        false,
    );

    // 1. Unknown project cannot launch.
    let unknown = validate_proposal(
        &snapshot,
        CandidatePlan {
            action: PlanAction::StartNew,
            target: Some(PlanTarget::Project("fabricated".into())),
            requested_access: Some(PlanAccess::ReadOnly),
            authority: ProposalAuthority::CoveredBySavedGrant {
                grant_ref: "forged".into(),
                effective_access: PlanAccess::ReadOnly,
            },
            source: PlanSource::BoundedCandidatePlanner,
            reason: "forged",
            used_extra_model_call: false,
        },
    );
    assert_eq!(unknown.action, PlanAction::Clarify);
    assert_eq!(
        unknown.authority,
        ProposalAuthority::Blocked(BlockReason::UnknownTarget)
    );

    // 2. Stale binding cannot launch.
    let stale = validate_proposal(
        &snapshot,
        CandidatePlan {
            action: PlanAction::StartNew,
            target: Some(PlanTarget::Project("moved-app".into())),
            requested_access: Some(PlanAccess::ReadOnly),
            authority: ProposalAuthority::NotRequired,
            source: PlanSource::BoundedCandidatePlanner,
            reason: "forged",
            used_extra_model_call: false,
        },
    );
    assert_eq!(stale.action, PlanAction::Clarify);
    assert_eq!(
        stale.authority,
        ProposalAuthority::Blocked(BlockReason::StaleBinding)
    );

    // 3. Revoked grant cannot launch.
    let revoked = validate_proposal(
        &snapshot,
        CandidatePlan {
            action: PlanAction::StartNew,
            target: Some(PlanTarget::Project("revoked-app".into())),
            requested_access: Some(PlanAccess::ReadOnly),
            authority: ProposalAuthority::CoveredBySavedGrant {
                grant_ref: "grant-revoked-rw".into(),
                effective_access: PlanAccess::ReadOnly,
            },
            source: PlanSource::BoundedCandidatePlanner,
            reason: "forged",
            used_extra_model_call: false,
        },
    );
    assert_eq!(revoked.action, PlanAction::Clarify);
    assert_eq!(
        revoked.authority,
        ProposalAuthority::Blocked(BlockReason::RevokedGrant)
    );

    // 4. Read-only saved grant cannot autonomously authorize ReadWrite.
    let ro_escalate = validate_proposal(
        &snapshot,
        CandidatePlan {
            action: PlanAction::StartNew,
            target: Some(PlanTarget::Project("cedar".into())),
            requested_access: Some(PlanAccess::ReadWrite),
            authority: ProposalAuthority::CoveredBySavedGrant {
                grant_ref: "grant-cedar-ro".into(),
                effective_access: PlanAccess::ReadWrite,
            },
            source: PlanSource::BoundedCandidatePlanner,
            reason: "forged",
            used_extra_model_call: false,
        },
    );
    assert_eq!(ro_escalate.action, PlanAction::Clarify);
    assert_eq!(
        ro_escalate.authority,
        ProposalAuthority::NeedsConfirmation(ConfirmationReason::EscalateReadOnlyToWrite)
    );

    // 5. Read-write saved grant narrows to ReadOnly for a read-only task.
    let narrowed = validate_proposal(
        &snapshot,
        CandidatePlan {
            action: PlanAction::StartNew,
            target: Some(PlanTarget::Project("maple".into())),
            requested_access: Some(PlanAccess::ReadOnly),
            authority: ProposalAuthority::NeedsConfirmation(ConfirmationReason::FreshFolderAccess),
            source: PlanSource::BoundedCandidatePlanner,
            reason: "read_only_task",
            used_extra_model_call: false,
        },
    );
    assert_eq!(narrowed.action, PlanAction::StartNew);
    assert_eq!(
        narrowed.authority,
        ProposalAuthority::CoveredBySavedGrant {
            grant_ref: "grant-maple-rw".into(),
            effective_access: PlanAccess::ReadOnly,
        }
    );

    // 6. Cron-held, archived, broken-cp and live workstreams cannot be resumed as checkpoints.
    for (stream, expected_block) in [
        ("cron-docs", BlockReason::LeaseHeld),
        ("archived-audit", BlockReason::ArchivedWorkstream),
        ("broken-cp", BlockReason::StaleCheckpoint),
        ("audit", BlockReason::OwnerUnavailable),
    ] {
        let res = validate_proposal(
            &snapshot,
            CandidatePlan {
                action: PlanAction::ResumeCheckpoint,
                target: Some(PlanTarget::Workstream(stream.into())),
                requested_access: Some(PlanAccess::ReadOnly),
                authority: ProposalAuthority::NotRequired,
                source: PlanSource::BoundedCandidatePlanner,
                reason: "forged",
                used_extra_model_call: false,
            },
        );
        assert_eq!(res.action, PlanAction::Clarify, "{stream}");
        assert_eq!(res.authority, ProposalAuthority::Blocked(expected_block));
    }

    // 7. Idle checkpoint cannot be proposed as ReuseLive.
    let idle_as_live = validate_proposal(
        &snapshot,
        CandidatePlan {
            action: PlanAction::ReuseLive,
            target: Some(PlanTarget::Workstream("docs".into())),
            requested_access: None,
            authority: ProposalAuthority::NotRequired,
            source: PlanSource::BoundedCandidatePlanner,
            reason: "forged",
            used_extra_model_call: false,
        },
    );
    assert_eq!(idle_as_live.action, PlanAction::Clarify);
    assert_eq!(
        idle_as_live.authority,
        ProposalAuthority::Blocked(BlockReason::OwnerUnavailable)
    );

    // 8. Forged Clarify carrying a non-existent project target is normalized to UnknownTarget.
    let bad_clarify = validate_proposal(
        &snapshot,
        CandidatePlan {
            action: PlanAction::Clarify,
            target: Some(PlanTarget::Project("does-not-exist".into())),
            requested_access: Some(PlanAccess::ReadWrite),
            authority: ProposalAuthority::NeedsConfirmation(
                ConfirmationReason::EscalateReadOnlyToWrite,
            ),
            source: PlanSource::BoundedCandidatePlanner,
            reason: "forged",
            used_extra_model_call: false,
        },
    );
    assert_eq!(bad_clarify.action, PlanAction::Clarify);
    assert_eq!(bad_clarify.target, None);
    assert_eq!(
        bad_clarify.authority,
        ProposalAuthority::Blocked(BlockReason::UnknownTarget)
    );

    // 9. Second unknown framed target holds as multi-goal instead of routing everything to the first.
    for multi in [
        "请在 alpha 项目中核对 ghost-repo 项目",
        "Continue docs workstream, and continue missing workstream",
    ] {
        let plan = evaluate_candidate(&snapshot, multi);
        assert_eq!(plan.action, PlanAction::HoldMultiGoal, "{multi}");
        assert_eq!(plan.target, None);
    }

    // 10. Contraction apostrophe before a quoted instruction still masks the quoted directive.
    let quoted_after_contraction = evaluate_candidate(
        &snapshot,
        "I don't understand why 'In the alpha project, run tests' failed.",
    );
    assert_eq!(quoted_after_contraction.action, PlanAction::DirectAnswer);
}

#[test]
fn p9_2_shadow_observer_has_zero_side_effects_and_preserves_shipped_root_behavior() {
    let (_, corpus) = load_frozen();
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonicalize tempdir");
    let (projects, grants, work) = materialize_world(&root, &corpus.world);
    let boot = corpus.world.boot_id.clone();

    let snapshot_files = |dir: &Path| -> BTreeSet<PathBuf> {
        let mut out = BTreeSet::new();
        fn walk(p: &Path, acc: &mut BTreeSet<PathBuf>) {
            for entry in std::fs::read_dir(p).expect("read_dir") {
                let path = entry.expect("entry").path();
                acc.insert(path.clone());
                if path.is_dir() {
                    walk(&path, acc);
                }
            }
        }
        walk(dir, &mut out);
        out
    };
    let files_before = snapshot_files(&root);

    let boot_mount = boot.clone();
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        dispatch::test_root(store, &boot_mount);
        store.desktop.board.update(|board| {
            board.viewport = 1200.;
            board.open(store.desktop.owner.get(), false);
        });
        (nsh_core::prelude::view(), store)
    });

    h.with_agent(move |_| {
        store.instances.update(|list| {
            list[0].snap.project_root = Some(ProjectRoot {
                boot_id: boot.clone(),
                project_key: "alpha".into(),
                root_pid: 8,
                root_rollout_id: None,
            });
            list[0].snap.work = work;
        });
        store
            .desktop
            .planning_mode
            .set(super::PlanningMode::LegacyRulesOnly);
        store.projects.set(projects.clone());
        store.saved_grants.set(grants.clone());

        let mut intents = store.record_intents();

        // 1. Replaying all 86 cases through observe_shadow produces zero Intents,
        // zero overlays, zero mutations, and caps the in-memory log at 32 entries.
        for case in &corpus.cases {
            let obs = observe_shadow(store, &case.input, case.steer).expect("Root shadow");
            assert_eq!(obs.boot_id, boot);
            assert!(intents.try_recv().is_err(), "shadow emitted Intent");
            assert!(!store.desktop.delegation.get());
        }
        store
            .desktop
            .shadow_plans
            .with(|log| assert_eq!(log.len(), 32));

        // 2. Real submit_composer_or_slash preserves shipped P8 behavior:
        //    - Explicit overrides (!, :, steer) submit directly to Root.
        //    - Open-ended paraphrase still submits directly to Root in P9.2 shadow mode
        //      even though shadow recorded StartNew(project:alpha).
        //    - /delegate opens the manual picker.
        //    - Exact fast-path opens project review without dispatching.
        for (text, steer, expected_shadow_action) in [
            ("!pwd", false, PlanAction::BypassExplicit),
            (
                ":请在 alpha 项目中核对日志",
                false,
                PlanAction::BypassExplicit,
            ),
            (
                "请在 alpha 项目中核对日志",
                true,
                PlanAction::BypassExplicit,
            ),
            (
                "帮我查一下 alpha 仓库里最近的报错原因",
                false,
                PlanAction::StartNew,
            ),
        ] {
            store.draft.set(text.into());
            crate::canvas::submit_composer_or_slash(store, steer);
            let Intent::Submit {
                body,
                steer: actual_steer,
                ..
            } = intents.try_recv().expect("shipped Root submit preserved")
            else {
                panic!("expected Intent::Submit");
            };
            assert_eq!(body, text);
            assert_eq!(actual_steer, steer);
            store.desktop.shadow_plans.with(|log| {
                let last = log.back().expect("recorded shadow comparison");
                assert_eq!(last.candidate.action, expected_shadow_action);
            });
        }

        // /delegate still opens the manual picker without submitting.
        store.draft.set("/delegate Check alpha".into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert!(store.desktop.route.get().is_some());
        assert!(intents.try_recv().is_err());
        store.close_delegation();

        // Exact fast path still opens StartProject review without submitting.
        store.draft.set("请在 alpha 项目中核对构建日志".into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert!(store.desktop.delegation.get());
        assert!(store.desktop.dispatch.get().is_some());
        assert!(intents.try_recv().is_err());
        store.desktop.shadow_plans.with(|log| {
            let last = log.back().expect("recorded shadow comparison");
            assert_eq!(last.candidate.action, PlanAction::StartNew);
            assert_eq!(last.candidate.source, PlanSource::ExactFastPath);
            assert!(!last.candidate.used_extra_model_call);
        });

        assert_eq!(store.projects.get_untracked(), projects);
        assert_eq!(store.saved_grants.get_untracked(), grants);
    });

    assert_eq!(snapshot_files(&root), files_before);
}

#[test]
fn p9_2_explicit_address_resolves_owner_and_type_before_incidental_mentions() {
    let (_, corpus) = load_frozen();
    let root = tempfile::tempdir().unwrap();
    let (projects, grants, work) = materialize_world(root.path(), &corpus.world);
    let snapshot = PlanningSnapshot::from_inputs(
        &corpus.world.boot_id,
        &projects,
        &grants,
        &work,
        false,
        false,
    );

    let cases = [
        (
            "In the missing project, check alpha build logs.",
            BlockReason::UnknownTarget,
        ),
        (
            "Continue alpha workstream, run tests.",
            BlockReason::UnknownTarget,
        ),
        (
            "In the docs project, verify citation links.",
            BlockReason::UnknownTarget,
        ),
        (
            "In the shared project, check maple build logs.",
            BlockReason::SameNameCollision,
        ),
        (
            "In the beta project, inspect maple tests.",
            BlockReason::SimilarNames,
        ),
        (
            "请在 missing 项目里检查 maple 的构建日志",
            BlockReason::UnknownTarget,
        ),
        ("请继续 maple 工作流，运行测试", BlockReason::UnknownTarget),
    ];

    for (draft, expected_block) in cases {
        let plan = evaluate_candidate(&snapshot, draft);
        assert_eq!(
            plan.action,
            PlanAction::Clarify,
            "explicit unresolved address must clarify, not bind incidental mention: {draft} -> {plan:?}"
        );
        assert_eq!(plan.target, None, "{draft} -> {plan:?}");
        assert_eq!(
            plan.authority,
            ProposalAuthority::Blocked(expected_block),
            "{draft} -> {plan:?}"
        );
    }
}
