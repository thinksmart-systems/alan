use super::*;
use crate::agent_runtime::root_recovery::RootRolloutState;
use alan_agent_engine::{CheckpointRecord, EffectRecord, EventRecord};
use tempfile::TempDir;

use crate::temporary_store::test_stores;

fn meta_line(rollout_id: &str, cwd: &str, started_at: &str) -> String {
    serde_json::to_string(&RolloutItem::AgentMachineMeta(AgentMachineMeta {
        memory_store_id: None,
        rollout_id: rollout_id.to_string(),
        process_path: "/proc/1".to_string(),
        started_at: started_at.to_string(),
        cwd: cwd.to_string(),
        model: "gpt-5.4".to_string(),
        reasoning_effort: None,
    }))
    .unwrap()
}

fn user_line(content: &str, timestamp: &str) -> String {
    serde_json::to_string(&RolloutItem::Message(MessageRecord {
        role: alan_agent_engine::RolloutMessageRole::User,
        content: Some(content.to_string()),
        tool_name: None,
        message: None,
        timestamp: timestamp.to_string(),
    }))
    .unwrap()
}

#[test]
fn discovery_tolerates_corrupt_torn_and_oversized_lines_and_scrubs_secrets() {
    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());

    let valid_path = stores.rollouts.join("r-valid.jsonl");
    let torn_content = format!(
        "{}\n{}\n{{\"bad\": \n{}\n{}\n",
        meta_line("r-valid", "/mnt/repo-a", "2026-11-18T10:00:00Z"),
        user_line(
            "Fix sk-proj-supersecret123456 and AIzaSyDummyKey1234567",
            "2026-11-18T10:00:05Z"
        ),
        user_line("Follow-up turn", "2026-11-18T10:02:00Z"),
        serde_json::to_string(&RolloutItem::Checkpoint(CheckpointRecord {
            checkpoint_id: "cp-1".to_string(),
            checkpoint_type: "confirmation".to_string(),
            summary: "confirm".to_string(),
            choice: None,
            knowledge_root: None,
            timestamp: "2026-11-18T10:03:00Z".to_string(),
        }))
        .unwrap()
    );
    fs::write(&valid_path, torn_content).unwrap();

    let oversized_path = stores.rollouts.join("r-oversized.jsonl");
    let giant_line = format!(
        "{{\"type\":\"message\",\"role\":\"assistant\",\"content\":\"{}\",\"timestamp\":\"2026-11-18T11:00:00Z\"}}",
        "x".repeat(MAX_SCAN_LINE_BYTES + 1024)
    );
    fs::write(
        &oversized_path,
        format!(
            "{}\n{}\n{}\n",
            meta_line("r-oversized", "/mnt/repo-a", "2026-11-18T11:00:00Z"),
            giant_line,
            user_line("Still readable after giant line", "2026-11-18T11:01:00Z"),
        ),
    )
    .unwrap();

    let catalog = discover_rollout_history(
        &stores,
        &HistoryProjectScope::from_cwd(Some("/mnt/repo-a")),
        None,
        None,
        10,
    );
    assert_eq!(catalog.entries.len(), 2);
    assert!(
        catalog
            .diagnostics
            .iter()
            .any(|d| d.message.contains("exceeded")),
        "diagnostics: {:?}",
        catalog.diagnostics
    );
    assert!(
        catalog
            .diagnostics
            .iter()
            .any(|d| d.message.contains("corrupt")),
        "diagnostics: {:?}",
        catalog.diagnostics
    );

    let valid = catalog
        .entries
        .iter()
        .find(|e| e.rollout_id == "r-valid")
        .unwrap();
    assert_eq!(valid.turn_count, 2);
    assert_eq!(valid.last_status, "paused");
    assert!(valid.has_pending_checkpoint);
    assert!(!valid.goal_snippet.contains("supersecret"));
    assert!(!valid.goal_snippet.contains("AIzaSy"));
    assert!(valid.goal_snippet.contains("[REDACTED]"));
}

#[test]
fn discovery_enforces_strict_cross_project_isolation_and_ignores_symlinks() {
    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());

    let repo_a_file = stores.rollouts.join("a.jsonl");
    let repo_b_file = stores.rollouts.join("b.jsonl");
    fs::write(
        &repo_a_file,
        format!(
            "{}\n{}\n",
            meta_line("roll-a", "/mnt/project", "2026-11-18T09:00:00Z"),
            user_line("Alpha secret plan", "2026-11-18T09:01:00Z")
        ),
    )
    .unwrap();
    fs::write(
        &repo_b_file,
        format!(
            "{}\n{}\ntorn\n",
            meta_line("roll-b", "/mnt/project", "2026-11-18T10:00:00Z"),
            user_line("Beta private plan", "2026-11-18T10:01:00Z")
        ),
    )
    .unwrap();

    let scope_a = HistoryProjectScope::from_cwd(Some("/mnt/project"))
        .with_fingerprint(Some(fingerprint_project_boundary("/host/repo-a")))
        .with_label(Some("repo-a".to_string()));
    let scope_b = HistoryProjectScope::from_cwd(Some("/mnt/project"))
        .with_fingerprint(Some(fingerprint_project_boundary("/host/repo-b")))
        .with_label(Some("repo-b".to_string()));

    record_rollout_project_index(&stores, &repo_a_file, &scope_a).unwrap();
    record_rollout_project_index(&stores, &repo_b_file, &scope_b).unwrap();

    #[cfg(unix)]
    {
        let outside = temp.path().join("outside.jsonl");
        fs::write(
            &outside,
            format!(
                "{}\n",
                meta_line("roll-outside", "/mnt/project", "2026-11-18T12:00:00Z")
            ),
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, stores.rollouts.join("sym.jsonl")).unwrap();
    }

    let catalog_a = discover_rollout_history(&stores, &scope_a, None, None, 10);
    assert_eq!(catalog_a.entries.len(), 1);
    assert_eq!(catalog_a.entries[0].rollout_id, "roll-a");
    assert_eq!(catalog_a.excluded_cross_project_count, 1);
    assert!(
        catalog_a.diagnostics.is_empty(),
        "{:?}",
        catalog_a.diagnostics
    );
    let catalog_b = discover_rollout_history(&stores, &scope_b, None, None, 10);
    assert_eq!(catalog_b.diagnostics.len(), 1);
    assert_eq!(catalog_b.diagnostics[0].file_name, "b.jsonl");
    assert_eq!(catalog_b.coverage, HistoryCoverage::Partial);

    let err = resolve_authorized_rollout_file(&stores, &scope_a, "roll-b").unwrap_err();
    assert!(err.to_string().contains("another project"));
    assert!(resolve_authorized_rollout_file(&stores, &scope_a, "roll-a").is_ok());

    let eff_file = stores.rollouts.join("eff.jsonl");
    fs::write(
        &eff_file,
        format!(
            "{}\n{}\n",
            meta_line("roll-eff", "/mnt/other", "2026-11-18T12:00:00Z"),
            serde_json::to_string(&RolloutItem::Effect(EffectRecord {
                effect_id: "e1".to_string(),
                process_path: "/proc/1".to_string(),
                tool_call_id: "t1".to_string(),
                idempotency_key: "k1".to_string(),
                effect_type: "write".to_string(),
                request_fingerprint: "fp".to_string(),
                result_digest: None,
                result_payload: None,
                status: EffectStatus::Unknown,
                applied_at: None,
                reason: None,
                dedupe_hit: false,
                timestamp: "2026-11-18T12:01:00Z".to_string(),
            }))
            .unwrap()
        ),
    )
    .unwrap();
    let eff_cat = discover_rollout_history(
        &stores,
        &HistoryProjectScope::from_cwd(Some("/mnt/other")),
        None,
        None,
        10,
    );
    assert_eq!(eff_cat.entries.len(), 1);
    assert!(eff_cat.entries[0].has_unknown_effects);
    assert_eq!(eff_cat.entries[0].last_status, "attention");
    let mut text = fs::read_to_string(&eff_file).unwrap();
    let RolloutItem::Effect(mut effect) =
        serde_json::from_str(text.lines().nth(1).unwrap()).unwrap()
    else {
        panic!("expected effect")
    };
    effect.status = EffectStatus::Applied;
    text.push_str(&serde_json::to_string(&RolloutItem::Effect(effect)).unwrap());
    text.push('\n');
    for event_type in ["child_failed", "turn_completed"] {
        text.push_str(
            &serde_json::to_string(&RolloutItem::Event(EventRecord {
                event_type: event_type.into(),
                payload: serde_json::json!({}),
                timestamp: "2026-11-18T12:02:00Z".into(),
            }))
            .unwrap(),
        );
        text.push('\n');
    }
    fs::write(eff_file, text).unwrap();
    let settled = discover_rollout_history(
        &stores,
        &HistoryProjectScope::from_cwd(Some("/mnt/other")),
        None,
        None,
        10,
    );
    assert!(!settled.entries[0].has_unknown_effects);
    assert_eq!(settled.entries[0].last_status, "completed");
}

// Exercise the AgentFS walk and Client actor projection, including the
// stat required by AgentRootFs before opening a history control for write.
async fn mounted_history(svc: Arc<HistoryDiscoveryService>) -> alan_shell::Shell {
    let root = Arc::new(alan_agentfs::AgentRootFs::new(Arc::new(
        alan_ap::reference::MemFs::empty(),
    )));
    root.bind_history_server(Arc::new(crate::flat_fs::FlatServiceFs::new(svc)))
        .await;
    alan_shell::Shell::new(alan_ap::InProcessTransport::new(
        root.actor_view(alan_agentfs::AgentActorView::Client),
    ))
}

#[tokio::test]
async fn history_service_fs_projects_catalog_and_rejects_cross_project_or_ephemeral_switch() {
    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let repo_a_file = stores.rollouts.join("a.jsonl");
    let repo_b_file = stores.rollouts.join("b.jsonl");
    fs::write(
        &repo_a_file,
        format!(
            "{}\n{}\n",
            meta_line("roll-a", "/mnt/repo-a", "2026-11-18T09:00:00Z"),
            user_line("Inspect logs", "2026-11-18T09:01:00Z")
        ),
    )
    .unwrap();
    fs::write(
        &repo_b_file,
        format!(
            "{}\n{}\n",
            meta_line("roll-b", "/mnt/repo-b", "2026-11-18T10:00:00Z"),
            user_line("Other workspace", "2026-11-18T10:01:00Z")
        ),
    )
    .unwrap();

    let switched: Arc<Mutex<Vec<Option<PathBuf>>>> = Arc::new(Mutex::new(Vec::new()));
    let ephemeral_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let svc = Arc::new(HistoryDiscoveryService::new(
        Arc::new({
            let stores = stores.clone();
            let ephemeral_flag = ephemeral_flag.clone();
            move || {
                let stores = stores.clone();
                let eph = ephemeral_flag.load(std::sync::atomic::Ordering::SeqCst);
                Box::pin(async move {
                    HistoryContext {
                        current: RootRolloutState::Durable(stores.rollouts.join("a.jsonl")),
                        stores: Some(stores),
                        scope: HistoryProjectScope::from_cwd(Some("/mnt/repo-a")),
                        ephemeral: eph,
                        ..Default::default()
                    }
                })
            }
        }),
        Arc::new({
            let switched = switched.clone();
            move |next| {
                let switched = switched.clone();
                Box::pin(async move {
                    switched.lock().unwrap().push(next);
                    Ok(())
                })
            }
        }),
    ));
    let shell = mounted_history(svc).await;

    let catalog: RolloutHistoryCatalog =
        serde_json::from_slice(&shell.cat("/history/catalog").await.unwrap()).unwrap();
    assert_eq!(catalog.entries.len(), 1);
    assert_eq!(catalog.entries[0].rollout_id, "roll-a");
    assert_eq!(catalog.excluded_cross_project_count, 1);

    // Cross-project switch must fail.
    assert!(shell.write("/history/ctl", b"resume roll-b").await.is_err());
    // Authorized switch succeeds cleanly without side-effect replay.
    shell.write("/history/ctl", b"resume roll-a").await.unwrap();
    shell.write("/history/ctl", b"fresh").await.unwrap();
    let recorded = switched.lock().unwrap().clone();
    assert_eq!(recorded, vec![Some(repo_a_file), None]);

    ephemeral_flag.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(shell.write("/history/ctl", b"resume roll-a").await.is_err());
}

#[tokio::test]
async fn history_summary_files_enforce_redaction_revision_and_delete() {
    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let memory_dir = temp.path().join("memory-store");
    let ephemeral_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let svc = Arc::new(
        HistoryDiscoveryService::new(
            Arc::new({
                let stores = stores.clone();
                let ephemeral_flag = ephemeral_flag.clone();
                move || {
                    let stores = stores.clone();
                    let eph = ephemeral_flag.load(std::sync::atomic::Ordering::SeqCst);
                    Box::pin(async move {
                        HistoryContext {
                            stores: Some(stores),
                            scope: HistoryProjectScope::from_cwd(Some("/mnt/repo-a")),
                            ephemeral: eph,
                            ..Default::default()
                        }
                    })
                }
            }),
            Arc::new(|_| Box::pin(async move { Ok(()) })),
        )
        .with_memory_store_provider(Arc::new({
            let memory_dir = memory_dir.clone();
            move || Some(memory_dir.clone())
        })),
    );
    let shell = mounted_history(svc).await;

    let initial: alan_agent_engine::ProjectContinuitySummaryView =
        serde_json::from_slice(&shell.cat("/history/summary").await.unwrap()).unwrap();
    assert!(!initial.exists);
    assert!(!initial.deleted);

    let edit_payload = serde_json::json!({
        "action": "edit",
        "text": "goal: Harden sandbox with sk-proj-secret1234567890",
        "expected_revision": 0
    });
    shell
        .write("/history/summary_ctl", edit_payload.to_string().as_bytes())
        .await
        .unwrap();

    let updated: alan_agent_engine::ProjectContinuitySummaryView =
        serde_json::from_slice(&shell.cat("/history/summary").await.unwrap()).unwrap();
    assert!(updated.exists);
    let summary = updated.summary.unwrap();
    assert_eq!(summary.revision, 1);
    assert!(!summary.goal.contains("sk-proj-secret"));
    assert!(summary.goal.contains("[REDACTED]"));

    // Stale expected_revision must be rejected.
    let stale_edit = serde_json::json!({
        "action": "edit",
        "text": "goal: Stale write",
        "expected_revision": 99
    });
    assert!(
        shell
            .write("/history/summary_ctl", stale_edit.to_string().as_bytes())
            .await
            .is_err()
    );

    let delete_payload = serde_json::json!({
        "action": "delete",
        "expected_revision": 1
    });
    shell
        .write(
            "/history/summary_ctl",
            delete_payload.to_string().as_bytes(),
        )
        .await
        .unwrap();

    let after_delete: alan_agent_engine::ProjectContinuitySummaryView =
        serde_json::from_slice(&shell.cat("/history/summary").await.unwrap()).unwrap();
    assert!(after_delete.deleted);
    assert!(!after_delete.markdown_recall_active);

    // Rollback restores previous revision (rev 1) from revision history.
    let rollback_payload = serde_json::json!({
        "action": "rollback",
        "target_revision": 1,
        "expected_revision": 2
    });
    shell
        .write(
            "/history/summary_ctl",
            rollback_payload.to_string().as_bytes(),
        )
        .await
        .unwrap();

    let after_rollback: alan_agent_engine::ProjectContinuitySummaryView =
        serde_json::from_slice(&shell.cat("/history/summary").await.unwrap()).unwrap();
    assert!(after_rollback.exists);
    assert!(!after_rollback.deleted);
    assert!(after_rollback.markdown_recall_active);
    let restored = after_rollback.summary.unwrap();
    assert_eq!(restored.revision, 3);
    assert!(restored.goal.contains("Harden sandbox"));

    ephemeral_flag.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(
        shell
            .write("/history/summary_ctl", b"delete")
            .await
            .is_err()
    );
}

#[test]
fn bound_history_survives_mount_changes_without_matching_another_root_slash() {
    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let file = stores.rollouts.join("a.jsonl");
    fs::write(&file, meta_line("run-a", "/", "2026-11-18T09:00:00Z")).unwrap();
    let root = HistoryProjectScope::from_cwd(Some("/"));
    let a = root.clone().bound("project-a");
    let b = root.clone().bound("project-b");
    assert!(resolve_authorized_rollout_file(&stores, &a, "run-a").is_err());
    record_rollout_project_index(&stores, &file, &a).unwrap();
    let mounted = HistoryProjectScope::from_cwd(Some("/mnt/project")).bound("project-a");
    assert!(resolve_authorized_rollout_file(&stores, &mounted, "run-a").is_ok());
    for other in [b, root] {
        assert!(
            discover_rollout_history(&stores, &other, None, None, 10)
                .entries
                .is_empty()
        );
        assert!(resolve_authorized_rollout_file(&stores, &other, "run-a").is_err());
    }
}

#[test]
fn catalog_coverage_distinguishes_empty_limited_and_offline_history() {
    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let scope = HistoryProjectScope::from_cwd(Some("/mnt/repo-a"));
    let query = |limit| discover_rollout_history(&stores, &scope, None, None, limit);
    assert_eq!(query(1).coverage, HistoryCoverage::Complete);
    for id in 0..=MAX_DISCOVERY_FILES {
        let key = format!("r-{id}");
        fs::write(
            stores.rollouts.join(format!("{key}.jsonl")),
            meta_line(&key, "/mnt/repo-a", "2026-11-18T10:00:00Z"),
        )
        .unwrap();
        if id == 0 {
            assert_eq!(query(1).coverage, HistoryCoverage::Complete);
        }
        if id == 1 {
            assert_eq!(query(1).coverage, HistoryCoverage::Partial);
        }
    }
    let limited = query(usize::MAX);
    assert_eq!(limited.entries.len(), MAX_DISCOVERY_FILES);
    assert_eq!(limited.coverage, HistoryCoverage::Partial);
    fs::rename(&stores.rollouts, temp.path().join("offline")).unwrap();
    assert_eq!(query(1).coverage, HistoryCoverage::Unavailable);
}

#[test]
fn unreadable_project_provenance_cannot_be_reset_by_discovery_or_registration() {
    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let scope = HistoryProjectScope::from_cwd(Some("/mnt/repo-a"));
    let path = stores.rollouts.join("r-1.jsonl");
    fs::write(
        &path,
        meta_line("r-1", "/mnt/repo-a", "2026-11-18T10:00:00Z"),
    )
    .unwrap();
    let index = stores.metadata.join(PROJECT_INDEX_FILENAME);
    fs::write(&index, b"{").unwrap();
    let catalog = discover_rollout_history(&stores, &scope, None, None, 1);
    assert_eq!(catalog.coverage, HistoryCoverage::Unavailable);
    assert!(catalog.entries.is_empty());
    assert!(resolve_authorized_rollout_file(&stores, &scope, "r-1").is_err());
    assert!(record_rollout_project_index(&stores, &path, &scope).is_err());
    assert_eq!(fs::read(index).unwrap(), b"{");
}

#[test]
fn latest_selection_cannot_bypass_an_explicit_project_boundary() {
    use crate::agent_runtime::root_recovery::select_with_rollout_id;
    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let file = stores.rollouts.join("first.jsonl");
    fs::write(&file, meta_line("session", "/", "2026-11-18T09:00:00Z")).unwrap();
    fs::write(stores.metadata.join("root-rollout"), "first.jsonl").unwrap();
    let root = HistoryProjectScope::from_cwd(Some("/"));
    let project = root.clone().bound("project-a");
    record_rollout_project_index(&stores, &file, &project).unwrap();
    let mut config = alan_agent_engine::AgentProcessConfig {
        store_bindings: Some(stores),
        ..Default::default()
    };
    let mut current = RootRolloutState::NotStarted;
    for scope in [root.clone(), root.clone().bound("project-b")] {
        assert!(
            select_with_rollout_id(&mut config, true, None, Some(&scope), &mut current).is_err()
        );
        assert!(config.recovery_rollout_path.is_none());
        assert!(matches!(current, RootRolloutState::NotStarted));
    }
    select_with_rollout_id(&mut config, true, None, Some(&project), &mut current).unwrap();
    assert_eq!(config.recovery_rollout_path.as_ref(), Some(&file));
    config.recovery_rollout_path = None;
    assert!(select_with_rollout_id(&mut config, false, None, Some(&root), &mut current).is_err());
    assert!(config.recovery_rollout_path.is_none());
}

#[test]
fn an_unbound_mount_cannot_resume_a_previous_grant_at_the_same_path() {
    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let file = stores.rollouts.join("grant.jsonl");
    fs::write(
        &file,
        meta_line("session", "/mnt/project", "2026-11-18T09:00:00Z"),
    )
    .unwrap();
    let root = HistoryProjectScope::from_cwd(Some("/mnt/project"));
    let first = root.clone().with_fingerprint(Some("grant-one".into()));
    assert!(resolve_authorized_rollout_file(&stores, &first, "session").is_err());
    record_rollout_project_index(&stores, &file, &first).unwrap();
    assert!(resolve_authorized_rollout_file(&stores, &first, "session").is_ok());
    for scope in [
        root.clone(),
        root.with_fingerprint(Some("grant-two".into())),
        HistoryProjectScope::default(),
    ] {
        assert!(
            discover_rollout_history(&stores, &scope, None, None, 10)
                .entries
                .is_empty()
        );
        assert!(resolve_authorized_rollout_file(&stores, &scope, "session").is_err());
    }
}

#[test]
fn changing_directory_does_not_transfer_history_to_the_destination() {
    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let root = HistoryProjectScope::from_cwd(Some("/"));
    let other = HistoryProjectScope::from_cwd(Some("/mnt/project"));
    let file = stores.rollouts.join("session.jsonl");
    let time = "2026-11-18T10:00:00Z";
    for name in ["project-cwd-v1", "cd"] {
        let action = RolloutItem::Event(EventRecord {
            event_type: "agent_action_v1".into(),
            timestamp: time.into(),
            payload: serde_json::json!({"record":{"name":name,"result":r#"{"outcome":{"cwd":"/mnt/project/src"}}"#}}),
        });
        fs::write(
            &file,
            format!(
                "{}\n{}\n",
                meta_line("session", "/", time),
                serde_json::to_string(&action).unwrap()
            ),
        )
        .unwrap();
        check_selected_scope(&stores, &file, &root).unwrap();
        assert!(resolve_authorized_rollout_file(&stores, &other, "session").is_err());
        assert!(
            discover_rollout_history(&stores, &other, None, None, 10)
                .entries
                .is_empty()
        );
        record_rollout_project_index(&stores, &file, &root).unwrap();
        check_selected_scope(&stores, &file, &root).unwrap();
        assert!(resolve_authorized_rollout_file(&stores, &other, "session").is_err());
    }
}

#[cfg(unix)]
#[test]
fn another_boot_can_discover_but_cannot_resume_a_live_recorder() {
    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let scope = HistoryProjectScope::from_cwd(Some("/mnt/repo-a"));
    let path = stores.rollouts.join("roll-a.jsonl");
    fs::write(
        &path,
        meta_line("roll-a", "/mnt/repo-a", "2026-11-18T10:00:00Z"),
    )
    .unwrap();
    let query = || discover_rollout_history(&stores, &scope, None, None, 10).entries[0].live;
    let select = || resolve_authorized_rollout_file(&stores, &scope, "roll-a");
    assert_eq!(query(), Some(false));
    let writer = fs::OpenOptions::new().write(true).open(&path).unwrap();
    writer.try_lock().unwrap();
    assert_eq!(query(), Some(true));
    assert!(select().unwrap_err().to_string().contains("live owner"));
    assert!(check_selected_scope(&stores, &path, &scope).is_err());
    let other = HistoryProjectScope::from_cwd(Some("/mnt/repo-b"));
    let refusal = || {
        check_selected_scope(&stores, &path, &other)
            .unwrap_err()
            .to_string()
    };
    let denied = refusal();
    assert!(denied.contains("outside the active project"));
    drop(writer);
    assert_eq!(denied, refusal());
    assert_eq!(query(), Some(false));
    assert_eq!(select().unwrap().0, path);
    check_selected_scope(&stores, &path, &scope).unwrap();
}

#[test]
fn budget_wait_tracks_recovery_even_without_an_ordinary_checkpoint() {
    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let file = stores.rollouts.join("budget.jsonl");
    let timestamp = "2026-11-18T12:01:00Z";
    let mut ledger = serde_json::json!({
        "version":1,"task_id":"one","phase":"paused","limits":{"tool_calls":1},
        "model_calls":0,"tool_calls":1,"elapsed_millis":100,"recovered_time_upper_bound":false
    });
    let line = |name: &str, payload| {
        serde_json::to_string(&RolloutItem::Event(EventRecord {
            event_type: name.into(),
            payload,
            timestamp: timestamp.into(),
        }))
        .unwrap()
    };
    let wait = serde_json::json!({"checkpoint":{
        "checkpoint_id":"task_budget_one","checkpoint_type":"task_budget_extension",
        "summary":"More tools","options":["reject","approve"],
        "details":{"budget":ledger,"additional":{"execution_seconds":0,"tool_calls":1,"model_calls":0}}
    }});
    let mut lines = vec![
        meta_line("budget", "/mnt/test", timestamp),
        user_line("Read", timestamp),
        line("agent_task_budget_v1", ledger.clone()),
        line("agent_task_budget_wait_v1", wait),
    ];
    let read = |lines: &[String]| {
        fs::write(&file, lines.join("\n") + "\n").unwrap();
        discover_rollout_history(
            &stores,
            &HistoryProjectScope::from_cwd(Some("/mnt/test")),
            None,
            None,
            10,
        )
        .entries
        .remove(0)
    };
    let entry = read(&lines);
    assert!(entry.has_pending_checkpoint);
    assert_eq!(entry.last_status, "paused");
    ledger["phase"] = serde_json::json!("completed");
    lines.push(line("agent_task_budget_v1", ledger));
    assert!(!read(&lines).has_pending_checkpoint);
}

#[test]
fn explicit_commands_settle_only_on_their_own_structured_result() {
    use RolloutMessageRole::{Assistant, Tool, User};
    use alan_agent_engine::InputIntent;
    use alan_agent_engine::tape::{Message, ToolRequest};

    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let file = stores.rollouts.join("command.jsonl");
    let timestamp = "2026-12-22T00:00:00Z";
    let line = |role, message| {
        serde_json::to_string(&RolloutItem::Message(MessageRecord {
            role,
            content: None,
            tool_name: None,
            message: Some(message),
            timestamp: timestamp.into(),
        }))
        .unwrap()
    };
    let status = |name: &str, intent, result: Option<(&str, bool)>| {
        let user = Message::User {
            parts: vec![],
            input_intent: intent,
            input_source: None,
        };
        let request = ToolRequest {
            id: "one".into(),
            name: name.into(),
            arguments: serde_json::json!({}),
        };
        let mut lines = vec![
            meta_line("command", "/mnt/test", timestamp),
            line(User, user),
            line(Assistant, Message::assistant_with_tools("", vec![request])),
        ];
        if let Some((id, success)) = result {
            lines.push(line(
                Tool,
                Message::tool_structured(id, serde_json::json!({"success":success})),
            ));
        }
        fs::write(&file, lines.join("\n") + "\n").unwrap();
        parse_rollout_file("command.jsonl", &file, SystemTime::UNIX_EPOCH, None)
            .entry
            .unwrap()
            .last_status
    };
    for name in ["bash", "cd"] {
        let command = Some(InputIntent::Command);
        assert_eq!(status(name, command, Some(("one", true))), "completed");
        assert_eq!(status(name, command, Some(("one", false))), "attention");
        assert_eq!(status(name, command, None), "partial");
        assert_eq!(status(name, command, Some(("other", true))), "partial");
        assert_eq!(status(name, None, Some(("one", true))), "partial");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn resume_receipt_requires_ready_replacement_and_authorized_source() {
    use crate::{ProcessLaunchContext, ServiceManager, ServiceManagerConfig};
    use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry};
    use alan_llm::MockLlmProvider;
    use std::time::Duration;

    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let source = stores.rollouts.join("selected.jsonl");
    let header = |cwd| meta_line("source", cwd, "2026-11-18T09:00:00Z");
    fs::write(&source, header("/")).unwrap();
    let manager = ServiceManager::boot(ServiceManagerConfig::ephemeral(
        AgentProcessConfig {
            store_bindings: Some(stores),
            ..Default::default()
        },
        ProcessLaunchContext::root(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    ))
    .await
    .unwrap();
    let shell = alan_shell::Shell::new(alan_ap::InProcessTransport::new(
        manager.local_entry().namespace_for_local_client(),
    ));
    let read = async || -> serde_json::Value {
        serde_json::from_slice(&shell.cat("/agent/history/catalog").await.unwrap()).unwrap()
    };
    let before = read().await;
    let old_pid = manager.root_pid();
    const RECEIPT: &str = "resumed_from_rollout_id";
    assert!(before.get(RECEIPT).is_none());
    shell
        .write("/agent/history/ctl", b"resume source")
        .await
        .unwrap();
    let after = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let snapshot = read().await;
            if snapshot.get(RECEIPT).is_some() && manager.root_pid() != old_pid {
                break snapshot;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("ready Root did not publish a receipt");
    assert_eq!(after[RECEIPT], "source");
    assert_ne!(after["current_rollout_id"], "source");
    assert_ne!(after["current_rollout_id"], before["current_rollout_id"]);
    assert_ne!(manager.root_pid(), old_pid);
    assert!(
        after["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["live"] == true && e["rollout_id"] == after["current_rollout_id"])
    );

    // A shared query, reclassification or deletion must never disclose a hidden source.
    shell
        .write("/agent/history/ctl", b"filter missing")
        .await
        .unwrap();
    assert!(read().await.get(RECEIPT).is_none());
    shell.write("/agent/history/ctl", b"filter").await.unwrap();
    assert_eq!(read().await[RECEIPT], "source");
    fs::write(&source, header("/other")).unwrap();
    assert!(read().await.get(RECEIPT).is_none());
    fs::remove_file(&source).unwrap();
    assert!(read().await.get(RECEIPT).is_none());

    // Discovery accepts a legacy preview. Replay requires rich message records,
    // so an acknowledged switch to this file fails during startup.
    let meta = meta_line("legacy", "/", "2026-11-18T09:00:00Z");
    let preview = user_line("legacy", "2026-11-18T09:01:00Z");
    fs::write(source, format!("{meta}\n{preview}\n")).unwrap();
    shell
        .write("/agent/history/ctl", b"resume legacy")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let unit = manager.state().lock().await.unit("root-agent").unwrap();
            assert!(read().await.get(RECEIPT).is_none());
            if unit.error.is_some() && unit.attempts >= 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("replacement Root did not report failed startup");
    manager.shutdown().await.unwrap();
}

#[test]
fn reviewed_reply_needs_its_request_content_and_successful_terminal_record() {
    use alan_agent_engine::DecisionRef;
    use serde_json::json;

    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let locator = DecisionRef {
        scope: HistoryProjectScope::default()
            .session("original")
            .project_fingerprint
            .unwrap(),
        project_key: "alpha".into(),
        rollout_id: uuid::Uuid::new_v4().to_string(),
        submission: "in1".into(),
        request: "r0".into(),
    };
    let dir = stores.rollouts.join("sessions").join(&locator.scope);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("rollout-test-{}.jsonl", locator.rollout_id));
    record_session_scope(&path, &locator.scope).unwrap();
    let event = |name: &str, payload| {
        serde_json::to_string(&RolloutItem::Event(EventRecord {
            event_type: name.to_string(),
            payload,
            timestamp: "now".into(),
        }))
        .unwrap()
    };
    let ask = json!({"type":"tool_call","name":"request_user_input","timestamp":"now","success":true,
        "arguments":{"questions":[{"kind":"text","prompt":"Title?"}]},
        "result":{"status":"pending_structured_input","request_id":"r0"}});
    let open = [
        meta_line(&locator.rollout_id, "/", "now"),
        event(
            "machine_input_dispatched_v1",
            json!({"submission_id":"in1"}),
        ),
        user_line("goal", "now"),
        ask.to_string(),
    ]
    .join("\n")
        + "\n";
    let question = || recorded_project_question(&stores, "original", &locator);
    fs::write(&path, &open).unwrap();
    assert_eq!(question().as_deref(), Some("Title?"));
    let maximum = "x".repeat(1024);
    fs::write(&path, open.replace("Title?", &maximum)).unwrap();
    assert_eq!(question(), Some(maximum));
    assert!(recorded_project_reply(&stores, "original", &locator).is_none());
    assert!(recorded_project_question(&stores, "rebound", &locator).is_none());
    for bad in [
        open.replace("in1", "other"),
        open.replace("r0", "r9"),
        open.replace("Title?", " "),
        open.replace("Title?", &"a".repeat(1025)),
        open.replace("text", "boolean"),
        open.replace("true", "false"),
        open.replace("pending_structured_input", "other"),
        open.replace("request_user_input", "request_confirmation"),
        format!("{open}{ask}\n"),
        format!("{open}{{"),
        format!(
            "{open}{}\n",
            event("decision_resume", json!({"input":"in1","request":"r0"}))
        ),
        format!(
            "{open}{}\n",
            event(
                "machine_input_dispatched_v1",
                json!({"submission_id":"other"})
            )
        ),
        format!("{open}{}\n", user_line("later", "now")),
        format!(
            "{open}{}\n",
            event(
                "input_terminal",
                json!({"inputs":["in1"],"status":"cancelled"})
            )
        ),
    ] {
        fs::write(&path, bad).unwrap();
        assert!(question().is_none());
    }
    let text = serde_json::to_string(&RolloutItem::Message(MessageRecord {
        role: RolloutMessageRole::Assistant,
        content: Some("original".into()),
        tool_name: None,
        message: None,
        timestamp: "now".into(),
    }))
    .unwrap();
    let history = [
        meta_line(&locator.rollout_id, "/", "now"),
        event("decision_resume", json!({"input":"past","request":"r0"})),
        event(
            "machine_input_dispatched_v1",
            json!({"submission_id":"in1"}),
        ),
        event("decision_resume", json!({"input":"in1","request":"other"})),
        event("decision_resume", json!({"input":"in1","request":"r0"})),
        text,
        event(
            "final_response",
            json!({"input":"in1","sha256":hex::encode(Sha256::digest(b"original"))}),
        ),
        event(
            "input_terminal",
            json!({"inputs":["in1"],"status":"completed"}),
        ),
        event(
            "machine_input_dispatched_v1",
            json!({"submission_id":"next"}),
        ),
        user_line("later", "now"),
    ]
    .join("\n")
        + "\n";
    fs::write(&path, &history).unwrap();
    let read = || recorded_project_reply(&stores, "original", &locator);
    assert_eq!(read().as_deref(), Some("original"));
    assert_eq!(recorded_project_reply(&stores, "rebound", &locator), None);
    for bad in [
        history.replace("r0", "r1"),
        history.replace("other", "r0"),
        history.replace("original", "edited"),
        history.replace("final_response", "commentary"),
        history.replace("completed", "failed"),
        history.replace("completed", "cancelled"),
        history.replace("input_terminal", "unconfirmed"),
        history.replace("in1", "other"),
        format!("{history}{{"),
    ] {
        fs::write(&path, bad).unwrap();
        assert_eq!(read(), None);
    }
}
