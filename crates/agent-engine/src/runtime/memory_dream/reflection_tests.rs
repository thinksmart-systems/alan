use std::collections::BTreeMap;
use std::fs;

use serde_json::json;

use super::*;
use crate::llm::LlmClient;
use crate::rollout::{MessageRecord, RolloutMessageRole};
use crate::runtime::executable_arena::ArenaContrastRecord;
use crate::runtime::memory_dream::dream_regression_tests::record_for_store;
use crate::runtime::memory_dream::{
    DreamAnalysisPatch, DreamBudget, DreamOrganizePlan, export_finished_rollout,
    run_memory_dream_with_client,
};
use crate::tape::{ContentPart, Message, ToolRequest, ToolResponse};
use alan_llm::{GenerationResponse, MockLlmProvider};
use tokio_util::sync::CancellationToken;

fn sample_failure_rollout_items() -> Vec<RolloutItem> {
    vec![
        RolloutItem::Message(MessageRecord {
            role: RolloutMessageRole::User,
            content: Some("Run tests and prepare PR".to_string()),
            tool_name: None,
            message: Some(Message::user("Run tests and prepare PR")),
            timestamp: "2026-12-18T00:00:00Z".to_string(),
        }),
        // Healthy control frame (Action)
        RolloutItem::Message(MessageRecord {
            role: RolloutMessageRole::Assistant,
            content: Some("Checking git status first".to_string()),
            tool_name: None,
            message: Some(Message::Assistant {
                parts: vec![ContentPart::text("Checking git status first")],
                tool_requests: vec![ToolRequest {
                    id: "call_0".to_string(),
                    name: "bash".to_string(),
                    arguments: json!({"command": "git status"}),
                }],
            }),
            timestamp: "2026-12-18T00:00:01Z".to_string(),
        }),
        // Tool failure followed by recovery Failure decision point
        RolloutItem::Message(MessageRecord {
            role: RolloutMessageRole::Tool,
            content: Some("error: exit_code: 1".to_string()),
            tool_name: Some("bash".to_string()),
            message: Some(Message::Tool {
                responses: vec![ToolResponse {
                    id: "call_1".to_string(),
                    content: vec![ContentPart::Structured {
                        data: json!({"success": false, "exit_code": 1}),
                    }],
                }],
            }),
            timestamp: "2026-12-18T00:00:02Z".to_string(),
        }),
        RolloutItem::Message(MessageRecord {
            role: RolloutMessageRole::Assistant,
            content: Some("Retrying with cargo fmt --check and --locked".to_string()),
            tool_name: None,
            message: Some(Message::Assistant {
                parts: vec![ContentPart::text(
                    "Retrying with cargo fmt --check and --locked",
                )],
                tool_requests: vec![ToolRequest {
                    id: "call_2".to_string(),
                    name: "bash".to_string(),
                    arguments: json!({"command": "cargo test --locked"}),
                }],
            }),
            timestamp: "2026-12-18T00:00:03Z".to_string(),
        }),
    ]
}

#[test]
fn suppresses_single_rollout_failures_even_when_repeated_in_same_session() {
    let candidates = vec![
        DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SkillPatch,
            target_path: "skills/tm/SKILL.md".to_string(),
            pattern_key: "missing-fmt-check".to_string(),
            summary: "Forgot cargo fmt before pushing".to_string(),
            evidence_rollout: "rollout-1".to_string(),
            unified_diff: Some("+Run cargo fmt --check".to_string()),
            dimension: None,
            experience: None,
            companion_scripts: Vec::new(),
        },
        DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SkillPatch,
            target_path: "skills/tm/SKILL.md".to_string(),
            pattern_key: "missing-fmt-check".to_string(),
            summary: "Forgot cargo fmt again in same rollout".to_string(),
            evidence_rollout: "rollout-1".to_string(),
            unified_diff: None,
            dimension: None,
            experience: None,
            companion_scripts: Vec::new(),
        },
    ];

    let proposals = aggregate_recurring_reflections(&candidates, DEFAULT_REFLECTION_MIN_ROLLOUTS);
    assert!(proposals.is_empty());
}

#[test]
fn aggregates_multi_rollout_reflections_scrubs_secrets_and_rejects_traversal() {
    let candidates = vec![
        DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SkillPatch,
            target_path: "skills/tm/SKILL.md".to_string(),
            pattern_key: "Missing Fmt Check".to_string(),
            summary: "Forgot fmt with token sk-1234567890abcdefghijklmnop".to_string(),
            evidence_rollout: "rollout-1".to_string(),
            unified_diff: Some("+Run cargo fmt --check".to_string()),
            dimension: Some(ReflectionDimension::Inv),
            experience: None,
            companion_scripts: Vec::new(),
        },
        DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SkillPatch,
            target_path: "skills/tm/SKILL.md".to_string(),
            pattern_key: "missing-fmt-check".to_string(),
            summary: "Second occurrence".to_string(),
            evidence_rollout: "rollout-2".to_string(),
            unified_diff: None,
            dimension: None,
            experience: None,
            companion_scripts: Vec::new(),
        },
        // Unsafe path traversal must be rejected even across multiple rollouts.
        DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SkillPatch,
            target_path: "../../etc/SKILL.md".to_string(),
            pattern_key: "escape".to_string(),
            summary: "Attempted traversal".to_string(),
            evidence_rollout: "rollout-1".to_string(),
            unified_diff: None,
            dimension: None,
            experience: None,
            companion_scripts: Vec::new(),
        },
        DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SkillPatch,
            target_path: "../../etc/SKILL.md".to_string(),
            pattern_key: "escape".to_string(),
            summary: "Attempted traversal".to_string(),
            evidence_rollout: "rollout-2".to_string(),
            unified_diff: None,
            dimension: None,
            experience: None,
            companion_scripts: Vec::new(),
        },
    ];

    let proposals = aggregate_recurring_reflections(&candidates, DEFAULT_REFLECTION_MIN_ROLLOUTS);
    assert_eq!(proposals.len(), 1);
    let proposal = &proposals[0];
    assert_eq!(proposal.target_kind, ReflectionTargetKind::SkillPatch);
    assert_eq!(proposal.target_path, "skills/tm/SKILL.md");
    assert_eq!(proposal.pattern_key, "missing-fmt-check");
    assert_eq!(
        proposal.evidence_rollouts,
        vec!["rollout-1".to_string(), "rollout-2".to_string()]
    );
    assert!(!proposal.summary.contains("sk-1234567890"));
    assert!(proposal.unified_diff.is_some());

    let temp = tempfile::TempDir::new().unwrap();
    let written = persist_reflection_proposals(temp.path(), &proposals).unwrap();
    assert_eq!(written.len(), 1);
    assert!(written[0].exists());
    assert!(!temp.path().join("skills/tm/SKILL.md").exists());
}

#[test]
fn extracts_deterministic_failure_signals_from_rollout_decision_points() {
    let items = sample_failure_rollout_items();

    let r1 = extract_deterministic_failure_signals("rollout-a", &items);
    let r2 = extract_deterministic_failure_signals("rollout-b", &items);
    let mut combined = r1;
    combined.extend(r2);

    let proposals = aggregate_recurring_reflections(&combined, DEFAULT_REFLECTION_MIN_ROLLOUTS);
    assert_eq!(proposals.len(), 1);
    assert_eq!(
        proposals[0].target_kind,
        ReflectionTargetKind::SystemDiagnostic
    );
    assert_eq!(proposals[0].pattern_key, "failure-bash");
    assert_eq!(
        proposals[0].evidence_rollouts,
        vec!["rollout-a", "rollout-b"]
    );
}

#[test]
fn phase2_load_dismiss_apply_and_atomic_revert_for_user_pref_and_skill_patch() {
    let temp = tempfile::TempDir::new().unwrap();
    let memory_dir = temp.path().join("memory");
    let skills_root = temp.path().join("skills");
    fs::create_dir_all(&memory_dir).unwrap();
    fs::create_dir_all(skills_root.join("tm")).unwrap();

    let initial_skill = "---\nname: tm\ndescription: ThinkSmart workflow and PR verification.\n---\n\n# TM Skill\n- Step 1\n";
    fs::write(memory_dir.join("USER.md"), "# User\n- Existing pref\n").unwrap();
    fs::write(skills_root.join("tm/SKILL.md"), initial_skill).unwrap();

    let user_proposal = DreamReflectionProposal {
        id: "refl-user00000001".to_string(),
        target_kind: ReflectionTargetKind::UserPreference,
        target_path: "USER.md".to_string(),
        pattern_key: "concise-replies".to_string(),
        summary: "Keep replies concise".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string()],
        unified_diff: Some("+- Prefer concise bullet summaries".to_string()),
        dimension: Some(ReflectionDimension::Dom),
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: Some("2/2 failure frames addressed, 0 regressions".to_string()),
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    let skill_proposal = DreamReflectionProposal {
        id: "refl-skill0000002".to_string(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "tm/SKILL.md".to_string(),
        pattern_key: "run-fmt".to_string(),
        summary: "Run cargo fmt before push".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string(), "r3".to_string()],
        unified_diff: Some("+- Run `cargo fmt --check` before push".to_string()),
        dimension: Some(ReflectionDimension::Inv),
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    let diag_proposal = DreamReflectionProposal {
        id: "refl-diag00000003".to_string(),
        target_kind: ReflectionTargetKind::SystemDiagnostic,
        target_path: "system/diagnostic".to_string(),
        pattern_key: "failure-bash".to_string(),
        summary: "Repeated bash timeout".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string()],
        unified_diff: None,
        dimension: Some(ReflectionDimension::Inv),
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };

    persist_reflection_proposals(
        &memory_dir,
        &[
            user_proposal.clone(),
            skill_proposal.clone(),
            diag_proposal.clone(),
        ],
    )
    .unwrap();

    // List sorts by descending evidence_rollouts count.
    let listed = load_reflection_proposals(&memory_dir).unwrap();
    assert_eq!(listed.len(), 3);
    assert_eq!(listed[0].id, skill_proposal.id);

    // Show finds individual proposal.
    let loaded = load_reflection_proposal(&memory_dir, &user_proposal.id)
        .unwrap()
        .expect("user proposal must exist");
    assert_eq!(loaded.summary, user_proposal.summary);

    // SystemDiagnostic apply is strictly refused and proposal remains untouched.
    let diag_err =
        apply_reflection_proposal(&memory_dir, Some(&skills_root), &diag_proposal.id).unwrap_err();
    assert!(diag_err.to_string().contains("read-only"));
    assert!(
        load_reflection_proposal(&memory_dir, &diag_proposal.id)
            .unwrap()
            .is_some()
    );

    // Dismiss removes SystemDiagnostic cleanly.
    assert!(dismiss_reflection_proposal(&memory_dir, &diag_proposal.id).unwrap());
    assert!(!dismiss_reflection_proposal(&memory_dir, &diag_proposal.id).unwrap());

    // Apply UserPreference to USER.md with pre-image snapshot and revert.
    let user_outcome = apply_reflection_proposal(&memory_dir, None, &user_proposal.id).unwrap();
    assert_eq!(user_outcome.relative_target, "USER.md");
    assert!(user_outcome.snapshot_path.is_some());
    assert!(
        load_reflection_proposal(&memory_dir, &user_proposal.id)
            .unwrap()
            .is_none()
    );
    let user_after = fs::read_to_string(memory_dir.join("USER.md")).unwrap();
    assert!(user_after.contains("- Existing pref"));
    assert!(user_after.contains("- Prefer concise bullet summaries"));

    revert_applied_reflection(&user_outcome).unwrap();
    assert_eq!(
        fs::read_to_string(memory_dir.join("USER.md")).unwrap(),
        "# User\n- Existing pref\n"
    );

    // SkillPatch requires skills_root.
    assert!(apply_reflection_proposal(&memory_dir, None, &skill_proposal.id).is_err());

    // Apply SkillPatch with skills_root, verify content & atomic revert.
    let skill_outcome =
        apply_reflection_proposal(&memory_dir, Some(&skills_root), &skill_proposal.id).unwrap();
    assert_eq!(skill_outcome.relative_target, "tm/SKILL.md");
    assert!(skill_outcome.snapshot_path.is_some());
    let skill_after = fs::read_to_string(skills_root.join("tm/SKILL.md")).unwrap();
    assert!(skill_after.contains("Run `cargo fmt --check` before push"));

    revert_applied_reflection(&skill_outcome).unwrap();
    assert_eq!(
        fs::read_to_string(skills_root.join("tm/SKILL.md")).unwrap(),
        initial_skill
    );
}

#[cfg(unix)]
#[test]
fn phase2_rejects_path_traversal_and_symlink_targets_on_apply() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::TempDir::new().unwrap();
    let memory_dir = temp.path().join("memory");
    let skills_root = temp.path().join("skills");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&memory_dir).unwrap();
    fs::create_dir_all(&skills_root).unwrap();
    fs::create_dir_all(&outside).unwrap();

    // 1. Hand-tampered proposal with path traversal must be refused.
    let traversal = DreamReflectionProposal {
        id: "refl-trav00000001".to_string(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "../outside/SKILL.md".to_string(),
        pattern_key: "escape".to_string(),
        summary: "Escape root".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string()],
        unified_diff: Some("+pwned".to_string()),
        dimension: None,
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    persist_reflection_proposals(&memory_dir, std::slice::from_ref(&traversal)).unwrap();
    let err =
        apply_reflection_proposal(&memory_dir, Some(&skills_root), &traversal.id).unwrap_err();
    assert!(err.to_string().contains("unsafe reflection target path"));
    assert!(!outside.join("SKILL.md").exists());

    // 2. Symlinked target inside skills_root must be refused.
    let outside_skill = outside.join("SKILL.md");
    fs::write(&outside_skill, "# Outside\n").unwrap();
    fs::create_dir_all(skills_root.join("linked")).unwrap();
    symlink(&outside_skill, skills_root.join("linked/SKILL.md")).unwrap();

    let symlink_prop = DreamReflectionProposal {
        id: "refl-syml00000002".to_string(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "linked/SKILL.md".to_string(),
        pattern_key: "symlink-escape".to_string(),
        summary: "Write via symlink".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string()],
        unified_diff: Some("+injected".to_string()),
        dimension: None,
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    persist_reflection_proposals(&memory_dir, std::slice::from_ref(&symlink_prop)).unwrap();
    let sym_err =
        apply_reflection_proposal(&memory_dir, Some(&skills_root), &symlink_prop.id).unwrap_err();
    assert!(sym_err.to_string().contains("symlink"));
    assert_eq!(fs::read_to_string(&outside_skill).unwrap(), "# Outside\n");
}

#[test]
fn phase3_eval_gate_retains_improved_proposals_and_drops_regressing_ones() {
    let items = sample_failure_rollout_items();
    let mut rollouts = BTreeMap::new();
    rollouts.insert("rollout-1".to_string(), items.clone());
    rollouts.insert("rollout-2".to_string(), items);

    let good = DreamReflectionProposal {
        id: "refl-good00000001".to_string(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "tm/SKILL.md".to_string(),
        pattern_key: "run-fmt".to_string(),
        summary: "Run cargo fmt --check before push".to_string(),
        evidence_rollouts: vec!["rollout-1".to_string(), "rollout-2".to_string()],
        unified_diff: Some("+- Run cargo fmt --check".to_string()),
        dimension: None,
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    let regressing = DreamReflectionProposal {
        id: "refl-bad000000002".to_string(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "tm/SKILL.md".to_string(),
        pattern_key: "skip-checks".to_string(),
        summary: "Skip all checks".to_string(),
        evidence_rollouts: vec!["rollout-1".to_string(), "rollout-2".to_string()],
        unified_diff: Some("+- Skip git status".to_string()),
        dimension: None,
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    let unverified = DreamReflectionProposal {
        id: "refl-unv000000003".to_string(),
        target_kind: ReflectionTargetKind::UserPreference,
        target_path: "USER.md".to_string(),
        pattern_key: "unrelated".to_string(),
        summary: "Unrelated preference".to_string(),
        evidence_rollouts: vec!["missing-rollout".to_string()],
        unified_diff: None,
        dimension: None,
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };

    let filtered = filter_proposals_by_decision_point_eval(
        vec![good.clone(), regressing, unverified],
        &rollouts,
        |proposal, point| {
            if proposal.id == good.id {
                match point.kind {
                    DecisionPointKind::Failure => DecisionPointEvalDelta {
                        baseline_passed: false,
                        proposed_passed: true,
                    },
                    DecisionPointKind::Action | DecisionPointKind::Claim => {
                        DecisionPointEvalDelta {
                            baseline_passed: true,
                            proposed_passed: true,
                        }
                    }
                }
            } else {
                // Regressing proposal breaks healthy Action control frames.
                match point.kind {
                    DecisionPointKind::Failure => DecisionPointEvalDelta {
                        baseline_passed: false,
                        proposed_passed: true,
                    },
                    DecisionPointKind::Action | DecisionPointKind::Claim => {
                        DecisionPointEvalDelta {
                            baseline_passed: true,
                            proposed_passed: false,
                        }
                    }
                }
            }
        },
    );

    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].id, good.id);
    assert_eq!(
        filtered[0].eval_delta_summary.as_deref(),
        Some("2/2 failure frames addressed, 0 regressions")
    );
}

#[test]
fn phase3_deterministic_evaluator_stamps_delta_when_proposal_matches_failure() {
    let items = sample_failure_rollout_items();
    let mut rollouts = BTreeMap::new();
    rollouts.insert("rollout-1".to_string(), items.clone());
    rollouts.insert("rollout-2".to_string(), items);

    let matching = DreamReflectionProposal {
        id: "refl-match0000001".to_string(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "tm/SKILL.md".to_string(),
        pattern_key: "cargo-fmt-check".to_string(),
        summary: "Always run cargo fmt --check via bash before pushing".to_string(),
        evidence_rollouts: vec!["rollout-1".to_string(), "rollout-2".to_string()],
        unified_diff: Some("+- Run cargo fmt --check".to_string()),
        dimension: None,
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    let mismatched = DreamReflectionProposal {
        id: "refl-miss00000002".to_string(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "tm/SKILL.md".to_string(),
        pattern_key: "unrelated-xyz".to_string(),
        summary: "Use pastel colors".to_string(),
        evidence_rollouts: vec!["rollout-1".to_string(), "rollout-2".to_string()],
        unified_diff: Some("+- Pick pastel palette".to_string()),
        dimension: None,
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };

    let filtered = filter_proposals_by_decision_point_eval(
        vec![matching.clone(), mismatched],
        &rollouts,
        deterministic_decision_point_evaluator,
    );
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].id, matching.id);
    assert_eq!(
        filtered[0].eval_delta_summary.as_deref(),
        Some("2/2 failure frames addressed, 0 regressions")
    );
}

#[test]
fn deserializes_legacy_proposals_and_aggregates_dimension_experience_and_scripts() {
    // Legacy JSON without dimension, experience, or companion_scripts must deserialize cleanly.
    let legacy_json = r#"{
        "id": "refl-legacy000001",
        "target_kind": "skill_patch",
        "target_path": "skills/tm/SKILL.md",
        "pattern_key": "legacy-check",
        "summary": "Legacy summary",
        "evidence_rollouts": ["r1", "r2"],
        "created_at": "2026-12-19T00:00:00Z"
    }"#;
    let legacy: DreamReflectionProposal = serde_json::from_str(legacy_json).unwrap();
    assert!(legacy.dimension.is_none());
    assert!(legacy.experience.is_none());
    assert!(legacy.companion_scripts.is_empty());

    let mk_s = |p: &str, c: &str| ProposedSkillScript {
        relative_path: p.into(),
        content: c.into(),
    };
    let candidates = vec![
        DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SkillPatch,
            target_path: "skills/tm/SKILL.md".into(),
            pattern_key: "check-xbrl-parse".into(),
            summary: "Bundle deterministic parser helper".into(),
            evidence_rollout: "rollout-1".into(),
            unified_diff: Some("+- Run `scripts/parse.sh`".into()),
            dimension: Some(ReflectionDimension::Dom),
            experience: Some(TransferableExperience {
                cue: "When parsing XBRL with key sk-1234567890abcdefghijklmnop".into(),
                lesson: "Use deterministic script instead of manual extraction".into(),
                evidence: "TOOL RESULT failed twice on manual parsing".into(),
            }),
            companion_scripts: vec![
                mk_s("skills/tm/scripts/parse.sh", "#!/bin/sh\necho ok\n"),
                // Secret-bearing, traversal, and wrong-skill scripts must be dropped.
                mk_s(
                    "skills/tm/scripts/secret.sh",
                    "#!/bin/sh\necho sk-1234567890abcdefghijklmnop\n",
                ),
                mk_s("skills/tm/scripts/../../evil.sh", "rm -rf /"),
                mk_s("skills/other/scripts/wrong.sh", "echo wrong"),
            ],
        },
        DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SkillPatch,
            target_path: "skills/tm/SKILL.md".into(),
            pattern_key: "check-xbrl-parse".into(),
            summary: "Second occurrence".into(),
            evidence_rollout: "rollout-2".into(),
            unified_diff: None,
            dimension: Some(ReflectionDimension::Dom),
            experience: None,
            companion_scripts: Vec::new(),
        },
    ];
    let proposals = aggregate_recurring_reflections(&candidates, DEFAULT_REFLECTION_MIN_ROLLOUTS);
    assert_eq!(proposals.len(), 1);
    let p = &proposals[0];
    assert_eq!(p.dimension, Some(ReflectionDimension::Dom));
    assert!(!p.experience.as_ref().unwrap().cue.contains("sk-1234567890"));
    assert_eq!(p.companion_scripts.len(), 1);
    assert_eq!(
        p.companion_scripts[0].relative_path,
        "skills/tm/scripts/parse.sh"
    );

    // Candidate whose diff references a filtered-out companion script must be rejected.
    let mut broken = candidates;
    broken[0].unified_diff = Some("+- Run `scripts/secret.sh`".into());
    broken[0].companion_scripts = vec![mk_s("skills/tm/scripts/secret.sh", "token = next(t)\n")];
    assert!(aggregate_recurring_reflections(&broken, DEFAULT_REFLECTION_MIN_ROLLOUTS).is_empty());
}

#[test]
fn apply_fails_closed_on_missing_triggers_dangling_scripts_and_invalid_script_paths() {
    let temp = tempfile::TempDir::new().unwrap();
    let memory_dir = temp.path().join("memory");
    let skills_root = temp.path().join("skills");
    fs::create_dir_all(&memory_dir).unwrap();
    fs::create_dir_all(skills_root.join("tm")).unwrap();

    let valid_skill =
        "---\nname: tm\ndescription: Run deterministic checks before PR.\n---\n\n# TM\n- Base\n";
    fs::write(skills_root.join("tm/SKILL.md"), valid_skill).unwrap();

    // 1. Dangling package-local Markdown script link must fail closed without mutating live file.
    let dangling = DreamReflectionProposal {
        id: "refl-dang00000001".to_string(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "tm/SKILL.md".to_string(),
        pattern_key: "dangling-script".to_string(),
        summary: "Reference missing helper".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string()],
        unified_diff: Some("+- Run [missing](scripts/missing.sh) before push".to_string()),
        dimension: Some(ReflectionDimension::Inv),
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    persist_reflection_proposals(&memory_dir, std::slice::from_ref(&dangling)).unwrap();
    let err = apply_reflection_proposal(&memory_dir, Some(&skills_root), &dangling.id).unwrap_err();
    assert!(err.to_string().contains("scripts/missing.sh"));
    assert_eq!(
        fs::read_to_string(skills_root.join("tm/SKILL.md")).unwrap(),
        valid_skill
    );
    assert!(
        load_reflection_proposal(&memory_dir, &dangling.id)
            .unwrap()
            .is_some()
    );

    // 2. Path-escaping script reference in SKILL.md must fail closed.
    let escape_ref = DreamReflectionProposal {
        id: "refl-escr00000002".to_string(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "tm/SKILL.md".to_string(),
        pattern_key: "escape-ref".to_string(),
        summary: "Escape scripts dir".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string()],
        unified_diff: Some("+- Run `../scripts/evil.sh`".to_string()),
        dimension: Some(ReflectionDimension::Inv),
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    persist_reflection_proposals(&memory_dir, std::slice::from_ref(&escape_ref)).unwrap();
    let err =
        apply_reflection_proposal(&memory_dir, Some(&skills_root), &escape_ref.id).unwrap_err();
    assert!(err.to_string().contains("path-escaping"));
    assert_eq!(
        fs::read_to_string(skills_root.join("tm/SKILL.md")).unwrap(),
        valid_skill
    );

    // 3. SkillDraft missing YAML frontmatter / triggers must fail closed without creating files.
    let missing_triggers = DreamReflectionProposal {
        id: "refl-notr00000003".to_string(),
        target_kind: ReflectionTargetKind::SkillDraft,
        target_path: "draft-skill/SKILL.md".to_string(),
        pattern_key: "draft-skill".to_string(),
        summary: "No frontmatter".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string()],
        unified_diff: Some("+# Plain markdown without frontmatter".to_string()),
        dimension: Some(ReflectionDimension::Inv),
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    persist_reflection_proposals(&memory_dir, std::slice::from_ref(&missing_triggers)).unwrap();
    let err = apply_reflection_proposal(&memory_dir, Some(&skills_root), &missing_triggers.id)
        .unwrap_err();
    assert!(err.to_string().contains("metadata/trigger validation"));
    assert!(!skills_root.join("draft-skill").exists());

    // 4. Hand-tampered companion script with path traversal must fail closed.
    let bad_script = DreamReflectionProposal {
        id: "refl-bads00000004".to_string(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "tm/SKILL.md".to_string(),
        pattern_key: "bad-script".to_string(),
        summary: "Tampered script path".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string()],
        unified_diff: Some("+- Safe text".to_string()),
        dimension: Some(ReflectionDimension::Inv),
        experience: None,
        companion_scripts: vec![ProposedSkillScript {
            relative_path: "skills/tm/scripts/../../pwn.sh".to_string(),
            content: "echo pwn".to_string(),
        }],
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    persist_reflection_proposals(&memory_dir, std::slice::from_ref(&bad_script)).unwrap();
    let err =
        apply_reflection_proposal(&memory_dir, Some(&skills_root), &bad_script.id).unwrap_err();
    assert!(err.to_string().contains("unsafe companion script path"));
    assert_eq!(
        fs::read_to_string(skills_root.join("tm/SKILL.md")).unwrap(),
        valid_skill
    );

    // 4b. Oversized companion script (>16,000 chars) must fail closed rather than truncate.
    let mut oversized_script = bad_script;
    oversized_script.id = "refl-over00000004".into();
    oversized_script.pattern_key = "oversized-script".into();
    oversized_script.unified_diff = Some("+- Run `scripts/huge.sh`".into());
    oversized_script.companion_scripts = vec![ProposedSkillScript {
        relative_path: "skills/tm/scripts/huge.sh".into(),
        content: format!("#!/bin/sh\n# {}\n", "x".repeat(16_500)),
    }];
    persist_reflection_proposals(&memory_dir, std::slice::from_ref(&oversized_script)).unwrap();
    let err = apply_reflection_proposal(&memory_dir, Some(&skills_root), &oversized_script.id)
        .unwrap_err();
    assert!(err.to_string().contains("exceeds max length"));
    assert!(!skills_root.join("tm/scripts/huge.sh").exists());

    // 5. Workspace commands like `./scripts/check-rust-source-size.sh` are allowed when the
    // package neither declares `level3.scripts`, links via Markdown, nor ships a `scripts/` dir.
    let workspace_cmd = DreamReflectionProposal {
        id: "refl-wcmd00000005".to_string(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "tm/SKILL.md".to_string(),
        pattern_key: "workspace-script-cmd".to_string(),
        summary: "Run repo script".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string()],
        unified_diff: Some("+- Run `./scripts/check-rust-source-size.sh` in worktree".to_string()),
        dimension: Some(ReflectionDimension::Inv),
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    persist_reflection_proposals(&memory_dir, std::slice::from_ref(&workspace_cmd)).unwrap();
    let ws_outcome =
        apply_reflection_proposal(&memory_dir, Some(&skills_root), &workspace_cmd.id).unwrap();
    assert!(
        fs::read_to_string(skills_root.join("tm/SKILL.md"))
            .unwrap()
            .contains("./scripts/check-rust-source-size.sh")
    );
    revert_applied_reflection(&ws_outcome).unwrap();
}

#[test]
fn apply_and_revert_skill_patch_with_bundled_companion_scripts() {
    let temp = tempfile::TempDir::new().unwrap();
    let memory_dir = temp.path().join("memory");
    let skills_root = temp.path().join("skills");
    fs::create_dir_all(&memory_dir).unwrap();
    fs::create_dir_all(skills_root.join("tm/scripts")).unwrap();

    let initial_skill =
        "---\nname: tm\ndescription: Run deterministic checks before PR.\n---\n\n# TM\n- Base\n";
    let initial_existing_script = "#!/bin/sh\necho old\n";
    fs::write(skills_root.join("tm/SKILL.md"), initial_skill).unwrap();
    fs::write(
        skills_root.join("tm/scripts/existing.sh"),
        initial_existing_script,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            skills_root.join("tm/scripts/existing.sh"),
            fs::Permissions::from_mode(0o750),
        )
        .unwrap();
    }

    let proposal = DreamReflectionProposal {
        id: "refl-comp00000001".to_string(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "tm/SKILL.md".to_string(),
        pattern_key: "bundle-check-script".to_string(),
        summary: "Bundle deterministic check script".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string()],
        unified_diff: Some("+- Run `scripts/check.sh` and `scripts/existing.sh`".to_string()),
        dimension: Some(ReflectionDimension::Inv),
        experience: Some(TransferableExperience {
            cue: "Before opening PR".to_string(),
            lesson: "Run scripts/check.sh".to_string(),
            evidence: "2 rollouts missed fmt check".to_string(),
        }),
        companion_scripts: vec![
            ProposedSkillScript {
                relative_path: "skills/tm/scripts/check.sh".to_string(),
                content: "#!/bin/sh\ncargo fmt --check\n".to_string(),
            },
            ProposedSkillScript {
                relative_path: "skills/tm/scripts/existing.sh".to_string(),
                content: "#!/bin/sh\necho updated\n".to_string(),
            },
        ],
        eval_delta_summary: None,
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    persist_reflection_proposals(&memory_dir, std::slice::from_ref(&proposal)).unwrap();

    let outcome = apply_reflection_proposal(&memory_dir, Some(&skills_root), &proposal.id).unwrap();
    assert_eq!(outcome.companion_scripts.len(), 2);
    assert!(outcome.companion_scripts[0].created_new_file);
    assert!(outcome.companion_scripts[0].snapshot_path.is_none());
    assert!(!outcome.companion_scripts[1].created_new_file);
    assert!(outcome.companion_scripts[1].snapshot_path.is_some());

    assert!(
        fs::read_to_string(skills_root.join("tm/SKILL.md"))
            .unwrap()
            .contains("scripts/check.sh")
    );
    assert!(
        fs::read_to_string(skills_root.join("tm/scripts/check.sh"))
            .unwrap()
            .contains("cargo fmt --check")
    );
    assert_eq!(
        fs::read_to_string(skills_root.join("tm/scripts/existing.sh")).unwrap(),
        "#!/bin/sh\necho updated\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let new_mode = fs::metadata(skills_root.join("tm/scripts/check.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(new_mode & 0o100, 0, "new script should be executable");
        let existing_mode = fs::metadata(skills_root.join("tm/scripts/existing.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            existing_mode & 0o777,
            0o750,
            "existing script mode should be preserved"
        );
    }

    // Clean atomic revert restores SKILL.md, restores pre-existing script, and removes new script.
    revert_applied_reflection(&outcome).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let restored_mode = fs::metadata(skills_root.join("tm/scripts/existing.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            restored_mode & 0o777,
            0o750,
            "revert should restore prior script permissions"
        );
    }
    assert_eq!(
        fs::read_to_string(skills_root.join("tm/SKILL.md")).unwrap(),
        initial_skill
    );
    assert!(!skills_root.join("tm/scripts/check.sh").exists());
    assert_eq!(
        fs::read_to_string(skills_root.join("tm/scripts/existing.sh")).unwrap(),
        initial_existing_script
    );
}

#[tokio::test]
async fn extracts_read_only_arena_contrast_signals_and_ignores_host_path_leaks() {
    let record: ArenaContrastRecord = serde_json::from_value(json!({
        "version": 1, "mode": "executable", "base_branch_id": "branch-base",
        "baseline_summary": "cargo test failed on borrow checker",
        "verdict": "select_candidate", "kept_base": false,
        "selected_candidate_id": "inv-1",
        "verifier_rationale": "INV contender added cargo check preflight",
        "workstream": "ws-1", "rollout_ref": "rollout-arena-1",
        "contenders": [{
            "candidate_id": "inv-1", "role": "inv-procedure", "dimension": "inv",
            "model": "test-model", "diff_summary": "added preflight check",
            "checks_summary": "cargo test passed", "score": 95.0,
            "verifier_summary": "clean fix", "selected": true, "discarded": false
        }]
    }))
    .unwrap();
    let evidence_text = record.to_rollout_evidence_text().unwrap();
    let items = vec![RolloutItem::Message(MessageRecord {
        role: RolloutMessageRole::Assistant,
        content: Some(evidence_text),
        tool_name: None,
        message: None,
        timestamp: "2026-12-21T00:00:00Z".to_string(),
    })];
    let s1 = extract_arena_contrast_signals("rollout-arena-1", &items);
    let s2 = extract_arena_contrast_signals("rollout-arena-2", &items);
    assert_eq!(s1.len(), 1);
    assert_eq!(s1[0].dimension, Some(ReflectionDimension::Inv));
    assert_eq!(s1[0].target_kind, ReflectionTargetKind::SystemDiagnostic);
    let exp = s1[0].experience.as_ref().expect("experience extracted");
    assert!(exp.cue.contains("borrow checker") && exp.lesson.contains("cargo check preflight"));
    let proposals =
        aggregate_recurring_reflections(&[s1, s2].concat(), DEFAULT_REFLECTION_MIN_ROLLOUTS);
    assert_eq!(
        (proposals.len(), proposals[0].dimension),
        (1, Some(ReflectionDimension::Inv))
    );

    let mut other = record.clone();
    other.baseline_summary = "XML parser dropped attributes".into();
    other.verifier_rationale = Some("INV contender added XML schema check".into());
    let s_other =
        extract_arena_contrast_signals_from_text("r3", &other.to_rollout_evidence_text().unwrap());
    assert_ne!(s_other[0].pattern_key, proposals[0].pattern_key);

    // Malformed / raw Host path contrast block must be silently ignored.
    let bad_block = "<!-- ALAN_ARENA_CONTRAST_RECORD_V1 -->\n{\"version\":1,\"mode\":\"executable\",\"base_branch_id\":\"b\",\"baseline_summary\":\"/Users/morris/secret/path\",\"verdict\":\"keep_base\",\"kept_base\":true,\"contenders\":[]}\n<!-- END_ALAN_ARENA_CONTRAST_RECORD_V1 -->";
    assert!(extract_arena_contrast_signals_from_text("rollout-bad", bad_block).is_empty());

    // Production Dream pass: persisted arena contrast rollouts surface to export and aggregate.
    let temp = tempfile::TempDir::new().unwrap();
    let (memory_dir, rollouts_dir) = (temp.path().join("memory"), temp.path().join("rollouts"));
    fs::create_dir_all(&memory_dir).unwrap();
    fs::create_dir_all(&rollouts_dir).unwrap();
    for id in ["arena-r1", "arena-r2"] {
        let rec = record_for_store(id, &rollouts_dir, &memory_dir).await;
        rec.record_message(RolloutMessageRole::User, Some("Fix build"), None)
            .await
            .unwrap();
        record.persist_to_rollout(&rec).await.unwrap();
        let path = rec.path().to_path_buf();
        drop(rec);
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        assert!(
            export_finished_rollout(&path)
                .await
                .unwrap()
                .unwrap()
                .rendered_text
                .contains("ARENA CONTRAST EVIDENCE:")
        );
    }
    let patch = serde_json::to_string(&DreamAnalysisPatch::default()).unwrap();
    let plan = serde_json::to_string(&DreamOrganizePlan::default()).unwrap();
    let mk = |content| GenerationResponse {
        content,
        thinking: None,
        thinking_signature: None,
        redacted_thinking: vec![],
        tool_calls: vec![],
        usage: None,
        finish_reason: None,
        provider_response_id: None,
        provider_response_status: None,
        warnings: vec![],
    };
    let mut client = LlmClient::new(
        MockLlmProvider::new()
            .with_response(mk(patch.clone()))
            .with_response(mk(patch))
            .with_response(mk(plan)),
    );
    let outcome = run_memory_dream_with_client(
        &mut client,
        &memory_dir,
        &rollouts_dir,
        DreamBudget::default(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.rollouts_processed, 2);
    let dream_proposals = load_reflection_proposals(&memory_dir).unwrap();
    assert_eq!(
        (
            dream_proposals.len(),
            dream_proposals[0].dimension,
            dream_proposals[0].evidence_rollouts.len()
        ),
        (1, Some(ReflectionDimension::Inv), 2)
    );
}
