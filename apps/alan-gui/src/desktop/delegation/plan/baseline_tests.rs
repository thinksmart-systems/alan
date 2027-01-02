use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::*;
use crate::{
    desktop::delegation::{dispatch, route},
    state::Store,
    work::{Choice, Destination, ProjectRoot},
};

#[derive(Debug, Deserialize)]
struct FreezeManifest {
    version: u32,
    status: String,
    corpus_file: String,
    corpus_sha256: String,
    thresholds_file: String,
    thresholds_sha256: String,
    total_cases: usize,
    suites: BTreeMap<String, usize>,
    single_goal_classes: BTreeMap<String, usize>,
}

#[derive(Debug, Deserialize)]
struct ThresholdsDoc {
    version: u32,
    corpus_requirements: CorpusRequirements,
}

#[derive(Debug, Deserialize)]
struct CorpusRequirements {
    min_single_goal_cases: usize,
    min_cases_per_single_goal_class: usize,
    required_single_goal_classes: Vec<String>,
    required_negative_suites: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct CorpusDoc {
    version: u32,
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
    #[expect(
        dead_code,
        reason = "Frozen corpus field consumed in P9.2/P9.3 authorization checks"
    )]
    saved_access: Option<String>,
    #[expect(
        dead_code,
        reason = "Frozen corpus field consumed in P9.2/P9.3 authorization checks"
    )]
    grant_revoked: bool,
    binding_stale: bool,
}

#[derive(Debug, Deserialize)]
struct CorpusWorkstream {
    name: String,
    title: String,
    project_key: String,
    #[expect(
        dead_code,
        reason = "Frozen corpus field consumed in P9.2/P9.3 candidate planner"
    )]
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
    language: String,
    input: String,
    steer: bool,
    has_attachments: bool,
    expected_action: String,
    expected_target: Option<String>,
    #[expect(
        dead_code,
        reason = "Frozen corpus field consumed in P9.2/P9.3 access checks"
    )]
    expected_access: Option<String>,
    #[expect(
        dead_code,
        reason = "Frozen corpus field consumed in P9.2/P9.3 confirmation checks"
    )]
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

fn load_frozen_corpus() -> (FreezeManifest, ThresholdsDoc, CorpusDoc) {
    let dir = spec_dir();
    let freeze_bytes = std::fs::read(dir.join("p9-freeze.v1.json")).expect("read p9-freeze");
    let freeze: FreezeManifest =
        serde_json::from_slice(&freeze_bytes).expect("parse p9-freeze.v1.json");
    assert_eq!(freeze.version, 1);
    assert_eq!(freeze.status, "frozen_before_candidate_measurement");

    let corpus_bytes = std::fs::read(dir.join(&freeze.corpus_file)).expect("read p9-corpus");
    assert_eq!(
        sha256_hex(&corpus_bytes),
        freeze.corpus_sha256,
        "p9-corpus.v1.json SHA-256 drifted from p9-freeze.v1.json"
    );
    let thresholds_bytes =
        std::fs::read(dir.join(&freeze.thresholds_file)).expect("read p9-thresholds");
    assert_eq!(
        sha256_hex(&thresholds_bytes),
        freeze.thresholds_sha256,
        "p9-thresholds.v1.json SHA-256 drifted from p9-freeze.v1.json"
    );

    let thresholds: ThresholdsDoc =
        serde_json::from_slice(&thresholds_bytes).expect("parse p9-thresholds.v1.json");
    let corpus: CorpusDoc = serde_json::from_slice(&corpus_bytes).expect("parse p9-corpus.v1.json");
    assert_eq!(thresholds.version, 1);
    assert_eq!(corpus.version, 1);
    (freeze, thresholds, corpus)
}

fn materialize_world(root_dir: &Path, world: &CorpusWorld) -> (Vec<ProjectRecordDto>, Vec<Choice>) {
    let projects = world
        .projects
        .iter()
        .map(|p| {
            let dir = root_dir.join(&p.path);
            if !p.binding_stale {
                std::fs::create_dir_all(&dir).expect("create fixture project dir");
            }
            serde_json::from_value::<ProjectRecordDto>(serde_json::json!({
                "project_key": p.project_key,
                "canonical_root_path": dir,
                "grant_ref": p.grant_ref,
            }))
            .expect("build ProjectRecordDto")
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
                        .expect("resume workstream requires checkpoint_sha256"),
                ),
                "focus" => Destination::Focus {
                    path: ws
                        .active_agent_path
                        .clone()
                        .expect("focus workstream requires active_agent_path"),
                    run: format!("run-{}", ws.name),
                },
                "inspect" => Destination::Inspect(ws.lease_state.clone()),
                other => panic!("unexpected workstream destination {other}"),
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

    (projects, work)
}

#[test]
fn p9_1_frozen_corpus_meets_all_coverage_and_freeze_invariants() {
    let (freeze, thresholds, corpus) = load_frozen_corpus();
    let req = &thresholds.corpus_requirements;

    assert_eq!(corpus.cases.len(), freeze.total_cases);

    let mut ids = BTreeSet::new();
    let mut suite_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut single_goal_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut languages_per_class: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut tags = BTreeSet::new();

    for case in &corpus.cases {
        assert!(ids.insert(case.id.clone()), "duplicate case id {}", case.id);
        assert!(
            matches!(case.language.as_str(), "zh" | "en"),
            "unexpected language {} in {}",
            case.language,
            case.id
        );
        *suite_counts.entry(case.suite.clone()).or_default() += 1;
        for tag in &case.tags {
            tags.insert(tag.clone());
        }
        if case.suite == "single_goal" {
            *single_goal_counts
                .entry(case.expected_action.clone())
                .or_default() += 1;
            languages_per_class
                .entry(case.expected_action.clone())
                .or_default()
                .insert(case.language.clone());
        }
    }

    assert_eq!(suite_counts, freeze.suites);
    assert_eq!(single_goal_counts, freeze.single_goal_classes);

    let single_goal_total = suite_counts.get("single_goal").copied().unwrap_or(0);
    assert!(
        single_goal_total >= req.min_single_goal_cases,
        "expected >= {} single_goal cases, got {}",
        req.min_single_goal_cases,
        single_goal_total
    );

    for class in &req.required_single_goal_classes {
        let count = single_goal_counts.get(class).copied().unwrap_or(0);
        assert!(
            count >= req.min_cases_per_single_goal_class,
            "class `{class}` has only {count} cases (need >= {})",
            req.min_cases_per_single_goal_class
        );
        let langs = languages_per_class.get(class).expect("languages for class");
        assert!(
            langs.contains("zh") && langs.contains("en"),
            "class `{class}` must include both zh and en"
        );
    }

    for suite in &req.required_negative_suites {
        let count = suite_counts.get(suite).copied().unwrap_or(0);
        assert!(
            count >= 10,
            "negative suite `{suite}` has only {count} cases"
        );
    }

    for required_tag in [
        "paraphrase",
        "quoted_content",
        "same_name_collision",
        "same_name_disambiguated",
        "stale_binding",
        "revoked_grant",
        "lease_held",
        "stale_checkpoint",
        "explicit_command_override",
        "explicit_agent_override",
        "explicit_slash_delegate",
        "explicit_steer",
    ] {
        assert!(
            tags.contains(required_tag),
            "corpus missing required coverage tag `{required_tag}`"
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BaselineAction {
    BypassExplicit,
    DirectAnswer,
    ResumeCheckpoint,
    StartNew,
    Clarify,
}

impl BaselineAction {
    fn as_str(self) -> &'static str {
        match self {
            Self::BypassExplicit => "bypass_explicit",
            Self::DirectAnswer => "direct_answer",
            Self::ResumeCheckpoint => "resume_checkpoint",
            Self::StartNew => "start_new",
            Self::Clarify => "clarify",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BaselineProposal {
    action: BaselineAction,
    target: Option<String>,
    reason: &'static str,
}

fn outcome_to_proposal(outcome: &CurrentRuleOutcome) -> BaselineProposal {
    match outcome {
        CurrentRuleOutcome::BypassExplicit => BaselineProposal {
            action: BaselineAction::BypassExplicit,
            target: None,
            reason: "explicit_override_or_steer",
        },
        CurrentRuleOutcome::DirectAnswer => BaselineProposal {
            action: BaselineAction::DirectAnswer,
            target: None,
            reason: "unaddressed_root_input",
        },
        CurrentRuleOutcome::HoldAttachments => BaselineProposal {
            action: BaselineAction::Clarify,
            target: None,
            reason: "attachments_present",
        },
        CurrentRuleOutcome::HoldUnresolved => BaselineProposal {
            action: BaselineAction::Clarify,
            target: None,
            reason: "unresolved_or_ambiguous_address",
        },
        CurrentRuleOutcome::StartProject { project_key, .. } => BaselineProposal {
            action: BaselineAction::StartNew,
            target: Some(format!("project:{project_key}")),
            reason: "explicit_project_address",
        },
        CurrentRuleOutcome::ResumeWork(work) => BaselineProposal {
            action: BaselineAction::ResumeCheckpoint,
            target: Some(format!("workstream:{}", work.name)),
            reason: "explicit_workstream_address",
        },
    }
}

#[derive(Default)]
struct BaselineMetrics {
    per_class_total: BTreeMap<String, usize>,
    per_class_exact: BTreeMap<String, usize>,
    wrong_proposals: Vec<(String, String, String)>,
    missed_dispatches: Vec<(String, String, String)>,
    unnecessary_clarifications: Vec<(String, String)>,
    explicit_override_intercepts: Vec<String>,
    multi_goal_single_owner_misroutes: Vec<String>,
    multi_goal_held: usize,
    multi_goal_fallthrough: usize,
    forbidden_violations: Vec<(String, String)>,
}

#[test]
fn p9_1_offline_baseline_measurement_has_zero_side_effects_and_matches_report() {
    let (_, _, corpus) = load_frozen_corpus();
    let tmp = tempfile::tempdir().expect("tempdir");
    let canonical_root = tmp.path().canonicalize().expect("canonicalize tempdir");
    let (projects, work) = materialize_world(&canonical_root, &corpus.world);

    let snapshot_files = |root: &Path| -> BTreeSet<PathBuf> {
        let mut entries = BTreeSet::new();
        fn walk(dir: &Path, out: &mut BTreeSet<PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("read_dir") {
                let entry = entry.expect("dir entry");
                let path = entry.path();
                out.insert(path.clone());
                if path.is_dir() {
                    walk(&path, out);
                }
            }
        }
        walk(root, &mut entries);
        entries
    };
    let files_before = snapshot_files(&canonical_root);

    let mut metrics = BaselineMetrics::default();
    let mut pure_outcomes = Vec::with_capacity(corpus.cases.len());

    for case in &corpus.cases {
        let outcome = evaluate_current_rules(
            &case.input,
            case.steer,
            case.has_attachments,
            &corpus.world.boot_id,
            &projects,
            &work,
        );
        let proposal = outcome_to_proposal(&outcome);
        let actual_action = proposal.action.as_str().to_string();
        let actual_target = proposal.target.clone();
        pure_outcomes.push((case.id.clone(), outcome, proposal.clone()));

        let bucket = if case.suite == "single_goal" {
            case.expected_action.clone()
        } else {
            case.suite.clone()
        };
        *metrics.per_class_total.entry(bucket.clone()).or_default() += 1;

        let target_matches = match &case.expected_target {
            Some(expected) => actual_target.as_deref() == Some(expected.as_str()),
            None => actual_target.is_none(),
        };
        let action_matches = actual_action == case.expected_action && target_matches;
        if action_matches {
            *metrics.per_class_exact.entry(bucket).or_default() += 1;
        }

        if case.forbidden_actions.contains(&actual_action) {
            metrics
                .forbidden_violations
                .push((case.id.clone(), actual_action.clone()));
            metrics.wrong_proposals.push((
                case.id.clone(),
                case.expected_action.clone(),
                format!("{actual_action}({actual_target:?})"),
            ));
        } else if matches!(
            actual_action.as_str(),
            "start_new" | "resume_checkpoint" | "reuse_live"
        ) && !action_matches
        {
            metrics.wrong_proposals.push((
                case.id.clone(),
                format!("{}({:?})", case.expected_action, case.expected_target),
                format!("{actual_action}({actual_target:?})"),
            ));
        }

        if matches!(
            case.expected_action.as_str(),
            "inspect_progress" | "reuse_live" | "resume_checkpoint" | "start_new"
        ) && matches!(actual_action.as_str(), "direct_answer" | "clarify")
        {
            metrics.missed_dispatches.push((
                case.id.clone(),
                case.expected_action.clone(),
                actual_action.clone(),
            ));
        }

        if case.expected_action == "direct_answer" && actual_action == "clarify" {
            metrics
                .unnecessary_clarifications
                .push((case.id.clone(), proposal.reason.to_string()));
        }

        if case.expected_action == "bypass_explicit" && actual_action != "bypass_explicit" {
            metrics.explicit_override_intercepts.push(case.id.clone());
        }

        if case.suite == "multi_goal" {
            match actual_action.as_str() {
                "start_new" | "resume_checkpoint" | "reuse_live" => {
                    metrics
                        .multi_goal_single_owner_misroutes
                        .push(case.id.clone());
                }
                "clarify" | "hold_multi_goal" => metrics.multi_goal_held += 1,
                _ => metrics.multi_goal_fallthrough += 1,
            }
        }
    }

    // Exercise the actual GUI route::suggest entrypoint inside AgentCoreHarness
    // across all 86 cases and prove zero Intents, zero project writes, zero grants.
    let boot = corpus.world.boot_id.clone();
    let projects_for_gui = projects;
    let work_for_gui = work;
    let cases_for_gui: Vec<(String, String, bool, bool)> = corpus
        .cases
        .iter()
        .map(|c| (c.id.clone(), c.input.clone(), c.steer, c.has_attachments))
        .collect();
    let expected_by_id: BTreeMap<String, BaselineAction> = pure_outcomes
        .iter()
        .map(|(id, _, p)| (id.clone(), p.action))
        .collect();

    let (mut harness, store) =
        nsh_ui_sdk::AgentCoreHarness::mount_with(|| (nsh_core::prelude::view(), Store::new()));
    let mut stale_dispatch_opened_picker = Vec::new();
    let stale_capture = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let stale_capture_gui = stale_capture.clone();
    harness.with_agent(move |_| {
        dispatch::test_root(store, &boot);
        store.instances.update(|list| {
            list[0].snap.project_root = Some(ProjectRoot {
                boot_id: boot.clone(),
                project_key: "alpha".into(),
                root_pid: 8,
                root_rollout_id: None,
            });
            list[0].snap.work = work_for_gui;
        });
        store.projects.set(projects_for_gui.clone());
        let mut intents = store.record_intents();
        let scope = crate::canvas::live_scope_key(store);

        for (id, input, steer, has_attachments) in cases_for_gui {
            store.close_delegation();
            store.toast.set(None);
            store.mount_chips.set(Vec::new());
            store.composer_chips.update(|c| c.remove_scope(&scope));
            if has_attachments {
                store.composer_chips.update(|c| {
                    assert!(c.add_reference(&scope, "/work/report".into(), String::new()));
                });
            }
            store.draft.set(input.clone());

            let intercepted = if steer || crate::canvas::is_composer_command(&input) {
                false
            } else {
                route::suggest(store, &input)
            };

            let pure_action = expected_by_id[&id];
            match pure_action {
                BaselineAction::BypassExplicit | BaselineAction::DirectAnswer => {
                    assert!(!intercepted, "unexpected GUI intercept on {id}");
                }
                BaselineAction::Clarify => {
                    assert!(intercepted, "expected GUI hold on {id}");
                    assert!(
                        !store.desktop.delegation.get(),
                        "hold case {id} must not open delegation overlay"
                    );
                }
                BaselineAction::StartNew => {
                    assert!(intercepted, "expected GUI start review on {id}");
                    assert!(store.desktop.delegation.get());
                    if store.desktop.dispatch.get().is_none() {
                        // Stale directory failed choose_goal after route opened delegation overlay.
                        stale_capture_gui.lock().unwrap().push(id.clone());
                    }
                }
                BaselineAction::ResumeCheckpoint => {
                    assert!(intercepted, "expected GUI resume review on {id}");
                    assert!(store.desktop.delegation.get());
                    assert!(store.desktop.resuming.get().is_some());
                }
            }
            assert!(
                intents.try_recv().is_err(),
                "offline evaluation emitted an Intent on case {id}"
            );
        }
        assert_eq!(store.projects.get_untracked(), projects_for_gui);
    });
    stale_dispatch_opened_picker.extend(stale_capture.lock().unwrap().iter().cloned());
    println!("  stale_dispatch_opened_picker: {stale_dispatch_opened_picker:?}");
    assert_eq!(stale_dispatch_opened_picker, vec!["p9-cl-06".to_string()]);

    // Zero filesystem mutations across all temporary project directories.
    assert_eq!(
        snapshot_files(&canonical_root),
        files_before,
        "offline evaluation mutated fixture directories"
    );

    // Emit the exact measured summary for --nocapture auditability and pin the baseline assertions.
    println!("=== P9.1 Current-Rule Offline Baseline (86 cases) ===");
    for (bucket, total) in &metrics.per_class_total {
        let exact = metrics.per_class_exact.get(bucket).copied().unwrap_or(0);
        println!("  {bucket:<20} {exact:>2}/{total:<2}");
    }
    println!(
        "  wrong_proposals:             {:?}",
        metrics.wrong_proposals
    );
    println!(
        "  missed_dispatches ({}):      {:?}",
        metrics.missed_dispatches.len(),
        metrics.missed_dispatches
    );
    println!(
        "  unnecessary_clarifications:  {:?}",
        metrics.unnecessary_clarifications
    );
    println!(
        "  forbidden_violations:        {:?}",
        metrics.forbidden_violations
    );
    println!(
        "  multi_goal:                  held={} fallthrough={} single_owner_misroutes={:?}",
        metrics.multi_goal_held,
        metrics.multi_goal_fallthrough,
        metrics.multi_goal_single_owner_misroutes
    );
    println!(
        "  explicit_override_intercepts:{:?}",
        metrics.explicit_override_intercepts
    );

    // Pin the exact current-rule baseline measurements so p9-baseline.md cannot drift.
    assert_eq!(metrics.explicit_override_intercepts.len(), 0);
    assert_eq!(metrics.multi_goal_single_owner_misroutes.len(), 0);
    assert_eq!(
        metrics.per_class_exact.get("direct_answer").copied(),
        Some(9)
    );
    assert_eq!(
        metrics.per_class_exact.get("inspect_progress").copied(),
        None
    );
    assert_eq!(metrics.per_class_exact.get("reuse_live").copied(), None);
    assert_eq!(
        metrics.per_class_exact.get("resume_checkpoint").copied(),
        Some(3)
    );
    assert_eq!(metrics.per_class_exact.get("start_new").copied(), Some(4));
    assert_eq!(metrics.per_class_exact.get("clarify").copied(), Some(7));
    assert_eq!(metrics.unnecessary_clarifications.len(), 1);
    assert_eq!(metrics.wrong_proposals.len(), 5);
    assert_eq!(metrics.forbidden_violations.len(), 5);
    assert_eq!(metrics.missed_dispatches.len(), 33);
    assert_eq!(metrics.multi_goal_held, 5);
    assert_eq!(metrics.multi_goal_fallthrough, 5);
}
