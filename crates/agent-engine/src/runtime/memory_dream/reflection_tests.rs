use std::collections::BTreeMap;
use std::fs;

use serde_json::json;

use super::*;
use crate::rollout::{MessageRecord, RolloutMessageRole};
use crate::tape::{ContentPart, Message, ToolRequest, ToolResponse};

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
        },
        DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SkillPatch,
            target_path: "skills/tm/SKILL.md".to_string(),
            pattern_key: "missing-fmt-check".to_string(),
            summary: "Forgot cargo fmt again in same rollout".to_string(),
            evidence_rollout: "rollout-1".to_string(),
            unified_diff: None,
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
        },
        DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SkillPatch,
            target_path: "skills/tm/SKILL.md".to_string(),
            pattern_key: "missing-fmt-check".to_string(),
            summary: "Second occurrence".to_string(),
            evidence_rollout: "rollout-2".to_string(),
            unified_diff: None,
        },
        // Unsafe path traversal must be rejected even across multiple rollouts.
        DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SkillPatch,
            target_path: "../../etc/SKILL.md".to_string(),
            pattern_key: "escape".to_string(),
            summary: "Attempted traversal".to_string(),
            evidence_rollout: "rollout-1".to_string(),
            unified_diff: None,
        },
        DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SkillPatch,
            target_path: "../../etc/SKILL.md".to_string(),
            pattern_key: "escape".to_string(),
            summary: "Attempted traversal".to_string(),
            evidence_rollout: "rollout-2".to_string(),
            unified_diff: None,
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

    fs::write(memory_dir.join("USER.md"), "# User\n- Existing pref\n").unwrap();
    fs::write(skills_root.join("tm/SKILL.md"), "# TM Skill\n- Step 1\n").unwrap();

    let user_proposal = DreamReflectionProposal {
        id: "refl-user00000001".to_string(),
        target_kind: ReflectionTargetKind::UserPreference,
        target_path: "USER.md".to_string(),
        pattern_key: "concise-replies".to_string(),
        summary: "Keep replies concise".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string()],
        unified_diff: Some("+- Prefer concise bullet summaries".to_string()),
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
        "# TM Skill\n- Step 1\n"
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
