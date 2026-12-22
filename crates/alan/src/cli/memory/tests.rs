use super::*;
use tempfile::TempDir;

#[test]
fn memory_cli_list_show_edit_revert_and_bm25_cjk_round_trip() {
    let temp = TempDir::new().unwrap();
    let stores = temp.path().join("stores");

    // 1. Initial edit creates `topics/preferences.md` in `personal` domain and scrubs secrets.
    let edit1 = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Edit {
                target: "topics/preferences.md".to_string(),
                content: Some(
                    "# Preferences\n用户偏好：使用 Rust 和中文。\nToken: sk-ant-secret1234567890\n"
                        .to_string(),
                ),
                file: None,
                domain: Some("personal".to_string()),
                json: true,
            },
        },
        None,
    )
    .unwrap();
    let edit1_report: MemoryEditReport = serde_json::from_str(&edit1).unwrap();
    assert_eq!(edit1_report.domain, "personal");
    assert!(edit1_report.snapshotted_revision.is_none());

    // 2. Second edit snapshots rev-0001 into `.revisions/` before updating.
    let edit2 = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Edit {
                target: "topics/preferences.md".to_string(),
                content: Some("# Preferences\nUpdated preference: English only.\n".to_string()),
                file: None,
                domain: Some("personal".to_string()),
                json: true,
            },
        },
        None,
    )
    .unwrap();
    let edit2_report: MemoryEditReport = serde_json::from_str(&edit2).unwrap();
    let rev1 = edit2_report
        .snapshotted_revision
        .expect("second edit must snapshot prior revision");
    assert_eq!(rev1.revision_id, "rev-0001");

    // 3. `show` reports sanitized content and revision history metadata.
    let show_out = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Show {
                target: "topics/preferences.md".to_string(),
                domain: Some("personal".to_string()),
                json: true,
            },
        },
        None,
    )
    .unwrap();
    let show_report: MemoryShowReport = serde_json::from_str(&show_out).unwrap();
    assert!(
        show_report
            .content
            .contains("Updated preference: English only.")
    );
    assert_eq!(show_report.revisions.len(), 1);
    assert_eq!(show_report.revisions[0].revision_id, "rev-0001");

    // 4. `revert` restores rev-0001 cleanly without leaking the scrubbed secret.
    let revert_out = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Revert {
                target: "topics/preferences.md".to_string(),
                revision: None,
                domain: Some("personal".to_string()),
                json: true,
            },
        },
        None,
    )
    .unwrap();
    let revert_report: MemoryRevertReport = serde_json::from_str(&revert_out).unwrap();
    assert_eq!(revert_report.restored_revision.revision_id, "rev-0001");
    assert!(revert_report.pre_revert_snapshot.is_some());

    let show_after = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Show {
                target: "topics/preferences.md".to_string(),
                domain: Some("personal".to_string()),
                json: false,
            },
        },
        None,
    )
    .unwrap();
    assert!(show_after.contains("用户偏好：使用 Rust 和中文。"));
    assert!(!show_after.contains("sk-ant-secret1234567890"));
    assert!(show_after.contains("[REDACTED"));

    // 5. Add a file to `project:alan` and verify BM25+CJK query + domain isolation.
    run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Edit {
                target: "cargo-errors.md".to_string(),
                content: Some("Rust 项目里的 Cargo 报错可通过 cargo check 排查。".to_string()),
                file: None,
                domain: Some("project:alan".to_string()),
                json: false,
            },
        },
        None,
    )
    .unwrap();

    // Default domain must NOT see `personal` or `project:alan`.
    let default_list = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::List {
                domain: None,
                query: Some("Rust 项目里的 Cargo 报错".to_string()),
                json: false,
            },
        },
        None,
    )
    .unwrap();
    assert!(default_list.contains("No memory matches"), "{default_list}");

    // Explicit `project:alan` search ranks `cargo-errors.md`.
    let proj_list = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::List {
                domain: Some("project:alan".to_string()),
                query: Some("Rust 项目里的 Cargo 报错".to_string()),
                json: true,
            },
        },
        None,
    )
    .unwrap();
    assert!(proj_list.contains("cargo-errors.md"), "{proj_list}");

    // Explicit `--domain all` finds both CJK hits.
    let all_list = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::List {
                domain: Some("all".to_string()),
                query: Some("用户偏好用哪种语言？".to_string()),
                json: true,
            },
        },
        None,
    )
    .unwrap();
    assert!(all_list.contains("topics/preferences.md"), "{all_list}");
}

#[cfg(unix)]
#[test]
fn memory_cli_rejects_traversal_and_symlink_escape() {
    use std::os::unix::fs::symlink;

    let temp = TempDir::new().unwrap();
    let stores = temp.path().join("stores");
    let default_dir = stores.join("default");
    fs::create_dir_all(&default_dir).unwrap();
    let outside = temp.path().join("outside.md");
    fs::write(&outside, "outside secret").unwrap();
    symlink(&outside, default_dir.join("escape.md")).unwrap();

    let err_traversal = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Show {
                target: "../outside.md".to_string(),
                domain: None,
                json: false,
            },
        },
        None,
    )
    .unwrap_err();
    assert!(err_traversal.to_string().contains("traversal"));

    let err_symlink = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Edit {
                target: "escape.md".to_string(),
                content: Some("overwrite".to_string()),
                file: None,
                domain: None,
                json: false,
            },
        },
        None,
    )
    .unwrap_err();
    assert!(err_symlink.to_string().contains("symlink"));
}

#[tokio::test]
async fn brief_and_dream_dry_run_cli_surface_work_hermetically() {
    let tmp = TempDir::new().unwrap();
    let stores = tmp.path().join("stores");
    let rollouts = tmp.path().join("rollouts");
    let default_store = stores.join("default");
    fs::create_dir_all(&default_store).unwrap();
    fs::create_dir_all(&rollouts).unwrap();

    // Silent when nothing is pending.
    let silent = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Brief {
                domain: None,
                brief_time: Some("00:00".to_string()),
                dismiss: false,
                json: false,
            },
        },
        None,
    )
    .unwrap();
    assert!(silent.is_empty());

    // Seed a committed dream brief and verify JSON + plain text + dismiss.
    let mut state = alan_agent_engine::DreamState::default();
    state.record_committed_dream(
        chrono::Utc::now(),
        &["r-cli-1".to_string()],
        vec!["MEMORY.md:rev-0001".to_string()],
        vec!["Integration tests no longer need TIDEWICK_DATA_DIR".to_string()],
        vec![alan_agent_engine::DreamBriefConflict {
            summary: "Deploy branch mismatch".to_string(),
            target_path: "topics/deploy.md".to_string(),
        }],
    );
    alan_agent_engine::save_dream_state_atomic(&default_store, &state).unwrap();

    let brief_json = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Brief {
                domain: None,
                brief_time: Some("00:00".to_string()),
                dismiss: false,
                json: true,
            },
        },
        None,
    )
    .unwrap();
    let report: MemoryBriefReport = serde_json::from_str(&brief_json).unwrap();
    assert!(report.due);
    assert_eq!(report.brief.unwrap().highlights.len(), 1);

    let dismiss_out = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Brief {
                domain: None,
                brief_time: Some("00:00".to_string()),
                dismiss: true,
                json: false,
            },
        },
        None,
    )
    .unwrap();
    assert!(dismiss_out.contains("dismissed morning brief"));

    // After dismiss, brief stays silent today.
    let after_dismiss = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Brief {
                domain: None,
                brief_time: Some("00:00".to_string()),
                dismiss: false,
                json: false,
            },
        },
        None,
    )
    .unwrap();
    assert!(after_dismiss.is_empty());

    // `alan memory dream --dry-run --json` inspects status without mutating memory.
    let dream_json = run_with_stores_and_rollouts(
        &stores,
        Some(&rollouts),
        MemoryArgs {
            action: MemoryAction::Dream {
                domain: None,
                dry_run: true,
                json: true,
            },
        },
        None,
    )
    .await
    .unwrap();
    let dream_report: MemoryDreamInspectReport = serde_json::from_str(&dream_json).unwrap();
    assert!(dream_report.dry_run);
    assert_eq!(dream_report.unconsolidated_rollouts, 0);
}

#[test]
fn startup_morning_brief_presents_once_per_day_and_respects_ephemeral_and_off() {
    use alan_agent_engine::{DreamBriefConflict, DreamState, save_dream_state_atomic};

    let tmp = TempDir::new().unwrap();
    let stores = tmp.path().join("memory-stores");
    let default_store = stores.join("default");
    std::fs::create_dir_all(&default_store).unwrap();

    let mut state = DreamState::default();
    state.record_committed_dream(
        chrono::Utc::now(),
        &["r-start-1".to_string()],
        vec!["MEMORY.md:rev-0001".to_string()],
        vec!["Captured deploy verification note".to_string()],
        vec![DreamBriefConflict {
            target_path: "topics/deploy.md".to_string(),
            summary: "Two staging URLs mentioned".to_string(),
        }],
    );
    save_dream_state_atomic(&default_store, &state).unwrap();

    // Ephemeral and `"off"` stay silent without consuming the brief.
    assert!(
        prepare_startup_morning_brief_in(&stores, &MemoryDomain::Default, "00:00", true).is_none()
    );
    assert!(
        prepare_startup_morning_brief_in(&stores, &MemoryDomain::Default, "off", false).is_none()
    );

    // A bound project domain does not surface or consume the default domain's brief.
    let project_domain = MemoryDomain::project("proj-alpha").unwrap();
    assert!(prepare_startup_morning_brief_in(&stores, &project_domain, "00:00", false).is_none());

    // First non-ephemeral startup on/after brief_time surfaces bullets + conflicts and marks today presented.
    let lines = prepare_startup_morning_brief_in(&stores, &MemoryDomain::Default, "00:00", false)
        .expect("due brief");
    assert!(lines[0].contains("Morning Brief [default]"));
    assert!(
        lines
            .iter()
            .any(|l| l.contains("Captured deploy verification note"))
    );
    assert!(lines.iter().any(|l| l.contains("CONFLICT:")));

    // Subsequent startup on the same local day stays silent.
    assert!(
        prepare_startup_morning_brief_in(&stores, &MemoryDomain::Default, "00:00", false).is_none()
    );
}

#[test]
fn memory_reflect_cli_list_show_apply_dismiss_and_brief_surfacing() {
    use super::reflect::{
        MemoryReflectAction, MemoryReflectApplyReport, MemoryReflectDismissReport,
        MemoryReflectListReport,
    };
    use alan_agent_engine::{
        DreamReflectionProposal, DreamState, ProposedSkillScript, ReflectionDimension,
        ReflectionTargetKind, TransferableExperience, persist_reflection_proposals,
        revert_applied_reflection, save_dream_state_atomic,
    };

    let tmp = TempDir::new().unwrap();
    let stores = tmp.path().join("stores");
    let default_store = stores.join("default");
    let skills_root = tmp.path().join("skills");
    std::fs::create_dir_all(&default_store).unwrap();
    std::fs::create_dir_all(skills_root.join("tm")).unwrap();
    let initial_tm_skill =
        "---\nname: tm\ndescription: ThinkSmart workflow and PR checks.\n---\n\n# TM\n- Base\n";
    std::fs::write(default_store.join("USER.md"), "# User\n- Base\n").unwrap();
    std::fs::write(skills_root.join("tm/SKILL.md"), initial_tm_skill).unwrap();

    let user_prop = DreamReflectionProposal {
        id: "refl-cliuser00001".to_string(),
        target_kind: ReflectionTargetKind::UserPreference,
        target_path: "USER.md".to_string(),
        pattern_key: "concise".to_string(),
        summary: "Prefer concise bullet answers".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string()],
        unified_diff: Some("+- Prefer concise bullet answers".to_string()),
        dimension: Some(ReflectionDimension::Dom),
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: Some("2/2 failure frames addressed, 0 regressions".to_string()),
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    let skill_prop = DreamReflectionProposal {
        id: "refl-cliskill0002".to_string(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "tm/SKILL.md".to_string(),
        pattern_key: "fmt-check".to_string(),
        summary: "Run cargo fmt before push".to_string(),
        evidence_rollouts: vec!["r1".to_string(), "r2".to_string()],
        unified_diff: Some("+- Run `scripts/check_fmt.sh` (cargo fmt --check)".to_string()),
        dimension: Some(ReflectionDimension::Inv),
        experience: Some(TransferableExperience {
            cue: "Before pushing Rust changes".to_string(),
            lesson: "Run scripts/check_fmt.sh".to_string(),
            evidence: "CI failed twice on formatting".to_string(),
        }),
        companion_scripts: vec![ProposedSkillScript {
            relative_path: "skills/tm/scripts/check_fmt.sh".to_string(),
            content: "#!/bin/sh\ncargo fmt --check\n".to_string(),
        }],
        eval_delta_summary: Some("2/2 failure frames addressed, 0 regressions".to_string()),
        created_at: "2026-12-19T00:00:00Z".to_string(),
    };
    let diag_prop = DreamReflectionProposal {
        id: "refl-clidiag00003".to_string(),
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
        &default_store,
        &[user_prop.clone(), skill_prop.clone(), diag_prop.clone()],
    )
    .unwrap();

    // Surface top 2 proposals in PendingMorningBrief and check plain-text brief output.
    let mut state = DreamState::default();
    state.record_pending_reflections(
        chrono::Utc::now(),
        vec![user_prop.clone(), skill_prop.clone(), diag_prop.clone()],
    );
    save_dream_state_atomic(&default_store, &state).unwrap();

    let brief_text = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Brief {
                domain: None,
                brief_time: Some("00:00".to_string()),
                dismiss: false,
                json: false,
            },
        },
        None,
    )
    .unwrap();
    assert!(brief_text.contains("Reflection suggestions (2):"));
    assert!(brief_text.contains(&user_prop.id));
    assert!(brief_text.contains(&skill_prop.id));
    assert!(!brief_text.contains(&diag_prop.id));

    // `reflect list --json` returns all 3 proposals.
    let list_json = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Reflect(MemoryReflectArgs {
                action: MemoryReflectAction::List {
                    domain: None,
                    json: true,
                },
            }),
        },
        None,
    )
    .unwrap();
    let list_report: MemoryReflectListReport = serde_json::from_str(&list_json).unwrap();
    assert_eq!(list_report.proposals.len(), 3);

    // `reflect show` displays proposal details and diff.
    let show_text = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Reflect(MemoryReflectArgs {
                action: MemoryReflectAction::Show {
                    id: user_prop.id,
                    domain: None,
                    json: false,
                },
            }),
        },
        None,
    )
    .unwrap();
    assert!(show_text.contains("Prefer concise bullet answers"));
    assert!(show_text.contains("2/2 failure frames addressed, 0 regressions"));

    // `reflect show` for a skill proposal displays dimension, experience, and companion script diff.
    let skill_show_text = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Reflect(MemoryReflectArgs {
                action: MemoryReflectAction::Show {
                    id: skill_prop.id.clone(),
                    domain: None,
                    json: false,
                },
            }),
        },
        None,
    )
    .unwrap();
    assert!(skill_show_text.contains("dimension: inv"));
    assert!(skill_show_text.contains("experience.cue: Before pushing Rust changes"));
    assert!(skill_show_text.contains("--- companion script: skills/tm/scripts/check_fmt.sh ---"));
    assert!(skill_show_text.contains("+cargo fmt --check"));

    // `reflect apply` refuses SystemDiagnostic.
    let diag_err = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Reflect(MemoryReflectArgs {
                action: MemoryReflectAction::Apply {
                    id: diag_prop.id.clone(),
                    skills_dir: Some(skills_root.clone()),
                    domain: None,
                    json: false,
                },
            }),
        },
        None,
    )
    .unwrap_err();
    assert!(diag_err.to_string().contains("read-only"));

    // `reflect dismiss` removes SystemDiagnostic.
    let dismiss_json = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Reflect(MemoryReflectArgs {
                action: MemoryReflectAction::Dismiss {
                    id: diag_prop.id,
                    domain: None,
                    json: true,
                },
            }),
        },
        None,
    )
    .unwrap();
    let dismiss_report: MemoryReflectDismissReport = serde_json::from_str(&dismiss_json).unwrap();
    assert!(dismiss_report.dismissed);

    // `reflect apply` applies SkillPatch into skills_root with pre-image snapshot and atomic revert.
    let apply_json = run_with_stores_root(
        &stores,
        MemoryArgs {
            action: MemoryAction::Reflect(MemoryReflectArgs {
                action: MemoryReflectAction::Apply {
                    id: skill_prop.id,
                    skills_dir: Some(skills_root.clone()),
                    domain: None,
                    json: true,
                },
            }),
        },
        None,
    )
    .unwrap();
    let apply_report: MemoryReflectApplyReport = serde_json::from_str(&apply_json).unwrap();
    assert_eq!(apply_report.outcome.relative_target, "tm/SKILL.md");
    assert!(apply_report.outcome.snapshot_path.is_some());
    assert_eq!(apply_report.outcome.companion_scripts.len(), 1);
    assert!(
        std::fs::read_to_string(skills_root.join("tm/SKILL.md"))
            .unwrap()
            .contains("cargo fmt --check")
    );
    assert!(skills_root.join("tm/scripts/check_fmt.sh").exists());
    revert_applied_reflection(&apply_report.outcome).unwrap();
    assert_eq!(
        std::fs::read_to_string(skills_root.join("tm/SKILL.md")).unwrap(),
        initial_tm_skill
    );
    assert!(!skills_root.join("tm/scripts/check_fmt.sh").exists());
}
