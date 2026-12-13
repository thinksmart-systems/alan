use super::*;
use alan_agent_engine::{
    WorkstreamPersistence, WorkstreamRecord, complete_workstream, upsert_workstream,
    write_inbox_digest,
};

fn init_fake_git_repo(dir: &Path, remote_url: &str) {
    let git_dir = dir.join(".git");
    std::fs::create_dir_all(&git_dir).unwrap();
    std::fs::write(
        git_dir.join("config"),
        format!("[remote \"origin\"]\n\turl = {remote_url}\n"),
    )
    .unwrap();
}

#[test]
fn project_bind_status_and_foreign_checkout_rejection() {
    let temp = tempfile::tempdir().unwrap();
    let projects_root = temp.path().join("System Store/services/projects");
    let primary = temp.path().join("work/alan");
    let foreign = temp.path().join("other/alan");
    std::fs::create_dir_all(&primary).unwrap();
    std::fs::create_dir_all(&foreign).unwrap();
    init_fake_git_repo(&primary, "git@github.com:example/alan.git");
    init_fake_git_repo(&foreign, "git@github.com:example/alan.git");

    // Unbound directory status fails cleanly.
    assert!(
        run_with_projects_root(
            &projects_root,
            &primary,
            ProjectArgs {
                action: ProjectAction::Status {
                    path: None,
                    json: true,
                },
            },
        )
        .is_err()
    );

    // Explicit bind succeeds and returns opaque project_key.
    let bind_out = run_with_projects_root(
        &projects_root,
        &primary,
        ProjectArgs {
            action: ProjectAction::Bind {
                path: None,
                grant_ref: Some("alan-repo".to_string()),
                json: true,
            },
        },
    )
    .unwrap();
    let binding: serde_json::Value = serde_json::from_str(&bind_out).unwrap();
    let project_key = binding["project_key"].as_str().unwrap().to_string();
    assert_eq!(binding["grant_ref"], "alan-repo");

    // Foreign checkout sharing Git remote & basename NEVER auto-binds.
    assert!(
        run_with_projects_root(
            &projects_root,
            &foreign,
            ProjectArgs {
                action: ProjectAction::Status {
                    path: None,
                    json: true,
                },
            },
        )
        .is_err()
    );

    // Add workstreams + unread digest and verify status counts.
    let active = WorkstreamRecord::new(
        "api-work",
        "Implement endpoints",
        WorkstreamPersistence::Persistent,
    );
    upsert_workstream(&projects_root, &project_key, active).unwrap();

    let idle = WorkstreamRecord::new(
        "ui-polish",
        "Polish status bar",
        WorkstreamPersistence::Persistent,
    );
    upsert_workstream(&projects_root, &project_key, idle).unwrap();
    complete_workstream(&projects_root, &project_key, "ui-polish", None, None).unwrap();

    let one_off =
        WorkstreamRecord::new("fix-typo", "Fix README typo", WorkstreamPersistence::OneOff);
    upsert_workstream(&projects_root, &project_key, one_off).unwrap();
    complete_workstream(&projects_root, &project_key, "fix-typo", None, None).unwrap();

    write_inbox_digest(
        &projects_root,
        &project_key,
        InboxDigestEntry::new(
            "wf-1",
            "daily-check",
            None,
            InboxDigestStatus::Ok,
            "All checks passed",
            "/tmp/runs.ndjson",
        ),
    )
    .unwrap();

    let status_out = run_with_projects_root(
        &projects_root,
        &primary,
        ProjectArgs {
            action: ProjectAction::Status {
                path: None,
                json: true,
            },
        },
    )
    .unwrap();
    let status: serde_json::Value = serde_json::from_str(&status_out).unwrap();
    assert_eq!(status["project_key"], project_key);
    assert_eq!(status["counts"]["running"], 1);
    assert_eq!(status["counts"]["idle"], 1);
    assert_eq!(status["counts"]["archived"], 1);
    assert_eq!(status["active_non_archived"], 2);
    assert_eq!(status["unread_inbox_count"], 1);
}

#[test]
fn project_inbox_list_and_ack_transitions() {
    let temp = tempfile::tempdir().unwrap();
    let projects_root = temp.path().join("System Store/services/projects");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let old = bind_project_dir(&projects_root, &repo, None).unwrap();
    unbind_project_dir(&projects_root, &repo).unwrap().unwrap();
    let binding = bind_project_dir(&projects_root, &repo, None).unwrap();
    let key = &binding.project_key;

    for (run_id, workflow_id) in [("wf-run-1", "nightly"), ("wf-run-2", "weekly")] {
        write_inbox_digest(
            &projects_root,
            key,
            InboxDigestEntry::new(
                run_id,
                workflow_id,
                None,
                InboxDigestStatus::Ok,
                format!("Finished {run_id}"),
                "/tmp/runs.ndjson",
            ),
        )
        .unwrap();
    }

    // A window opened before this path was rebound must never digest the new project's runs.
    for ack_all in [false, true] {
        let err = run_with_projects_root(
            &projects_root,
            &repo,
            ProjectArgs {
                action: ProjectAction::Inbox {
                    path: None,
                    expect_project: Some(old.project_key.clone()),
                    ack: None,
                    ack_all,
                    all: false,
                    json: true,
                },
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("Inbox project changed"));
    }

    // List unread shows both.
    let list_out = run_with_projects_root(
        &projects_root,
        &repo,
        ProjectArgs {
            action: ProjectAction::Inbox {
                path: None,
                expect_project: None,
                ack: None,
                ack_all: false,
                all: false,
                json: true,
            },
        },
    )
    .unwrap();
    let list_json: serde_json::Value = serde_json::from_str(&list_out).unwrap();
    assert_eq!(list_json["unread_count"], 2);
    assert_eq!(list_json["entries"].as_array().unwrap().len(), 2);

    // Ack single run_id sets digested_at and decrements unread count.
    let ack_one_out = run_with_projects_root(
        &projects_root,
        &repo,
        ProjectArgs {
            action: ProjectAction::Inbox {
                path: None,
                expect_project: None,
                ack: Some("wf-run-1".to_string()),
                ack_all: false,
                all: false,
                json: true,
            },
        },
    )
    .unwrap();
    let ack_one_json: serde_json::Value = serde_json::from_str(&ack_one_out).unwrap();
    assert_eq!(ack_one_json["unread_count"], 1);
    assert_eq!(ack_one_json["acknowledged_count"], 1);
    assert!(ack_one_json["entries"][0]["digested_at"].is_string());

    // Ack all clears remaining unread digests.
    let ack_all_out = run_with_projects_root(
        &projects_root,
        &repo,
        ProjectArgs {
            action: ProjectAction::Inbox {
                path: None,
                expect_project: Some(key.clone()),
                ack: None,
                ack_all: true,
                all: false,
                json: true,
            },
        },
    )
    .unwrap();
    let ack_all_json: serde_json::Value = serde_json::from_str(&ack_all_out).unwrap();
    assert_eq!(ack_all_json["unread_count"], 0);
    assert_eq!(ack_all_json["acknowledged_count"], 1);
    assert_eq!(ack_all_json["entries"][0]["run_id"], "wf-run-2");
    assert!(ack_all_json["entries"][0]["digested_at"].is_string());

    // Default list is now empty, while --all shows both digested entries.
    let unread_after = run_with_projects_root(
        &projects_root,
        &repo,
        ProjectArgs {
            action: ProjectAction::Inbox {
                path: None,
                expect_project: None,
                ack: None,
                ack_all: false,
                all: false,
                json: true,
            },
        },
    )
    .unwrap();
    let unread_after_json: serde_json::Value = serde_json::from_str(&unread_after).unwrap();
    assert_eq!(unread_after_json["unread_count"], 0);
    assert_eq!(unread_after_json["entries"].as_array().unwrap().len(), 0);

    let all_after = run_with_projects_root(
        &projects_root,
        &repo,
        ProjectArgs {
            action: ProjectAction::Inbox {
                path: None,
                expect_project: None,
                ack: None,
                ack_all: false,
                all: true,
                json: true,
            },
        },
    )
    .unwrap();
    let all_after_json: serde_json::Value = serde_json::from_str(&all_after).unwrap();
    assert_eq!(all_after_json["unread_count"], 0);
    assert_eq!(all_after_json["entries"].as_array().unwrap().len(), 2);
}

#[test]
fn project_list_and_streams_lifecycle() {
    let temp = tempfile::tempdir().unwrap();
    let projects_root = temp.path().join("System Store/services/projects");
    let repo_a = temp.path().join("work/alpha");
    let repo_b = temp.path().join("work/beta");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();

    let empty_list = run_with_projects_root(
        &projects_root,
        &repo_a,
        ProjectArgs {
            action: ProjectAction::List { json: true },
        },
    )
    .unwrap();
    let empty_json: serde_json::Value = serde_json::from_str(&empty_list).unwrap();
    assert_eq!(empty_json["projects"].as_array().unwrap().len(), 0);

    bind_project_dir(&projects_root, &repo_a, Some("alpha-grant".to_string())).unwrap();
    bind_project_dir(&projects_root, &repo_b, None).unwrap();

    // Missing --scope on --create fails cleanly.
    assert!(
        run_with_projects_root(
            &projects_root,
            &repo_a,
            ProjectArgs {
                action: ProjectAction::Streams {
                    path: None,
                    create: Some("api-refactor".to_string()),
                    scope: None,
                    persistence: CliWorkstreamPersistence::Persistent,
                    write_mode: CliWorkstreamWriteMode::Worktree,
                    archive: None,
                    all: false,
                    json: true,
                },
            },
        )
        .is_err()
    );

    let created = run_with_projects_root(
        &projects_root,
        &repo_a,
        ProjectArgs {
            action: ProjectAction::Streams {
                path: None,
                create: Some("api-refactor".to_string()),
                scope: Some("Split HTTP handlers into domain modules".to_string()),
                persistence: CliWorkstreamPersistence::Persistent,
                write_mode: CliWorkstreamWriteMode::Worktree,
                archive: None,
                all: false,
                json: true,
            },
        },
    )
    .unwrap();
    let created_json: serde_json::Value = serde_json::from_str(&created).unwrap();
    assert_eq!(created_json["counts"]["idle"], 1);
    assert_eq!(created_json["streams"][0]["name"], "api-refactor");
    assert_eq!(created_json["streams"][0]["state"], "idle");
    assert_eq!(created_json["streams"][0]["write_mode"], "worktree");

    let listed = run_with_projects_root(
        &projects_root,
        &repo_a,
        ProjectArgs {
            action: ProjectAction::List { json: true },
        },
    )
    .unwrap();
    let listed_json: serde_json::Value = serde_json::from_str(&listed).unwrap();
    let projects = listed_json["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0]["streams"].as_array().unwrap().len(), 1);
    assert_eq!(projects[1]["streams"].as_array().unwrap().len(), 0);

    let archived = run_with_projects_root(
        &projects_root,
        &repo_a,
        ProjectArgs {
            action: ProjectAction::Streams {
                path: None,
                create: None,
                scope: None,
                persistence: CliWorkstreamPersistence::Persistent,
                write_mode: CliWorkstreamWriteMode::ReadOnly,
                archive: Some("api-refactor".to_string()),
                all: false,
                json: true,
            },
        },
    )
    .unwrap();
    let archived_json: serde_json::Value = serde_json::from_str(&archived).unwrap();
    assert_eq!(archived_json["counts"]["idle"], 0);
    assert_eq!(archived_json["counts"]["archived"], 1);
    assert_eq!(archived_json["streams"].as_array().unwrap().len(), 0);

    let all_streams = run_with_projects_root(
        &projects_root,
        &repo_a,
        ProjectArgs {
            action: ProjectAction::Streams {
                path: None,
                create: None,
                scope: None,
                persistence: CliWorkstreamPersistence::Persistent,
                write_mode: CliWorkstreamWriteMode::ReadOnly,
                archive: None,
                all: true,
                json: true,
            },
        },
    )
    .unwrap();
    let all_json: serde_json::Value = serde_json::from_str(&all_streams).unwrap();
    assert_eq!(all_json["streams"].as_array().unwrap().len(), 1);
    assert_eq!(all_json["streams"][0]["state"], "archived");
}

#[test]
fn archiving_workstream_respects_active_stream_lease() {
    use alan_agent_engine::{StreamLeaseAcquireResult, StreamLeaseGuard, StreamLeaseHolderKind};
    let temp = tempfile::tempdir().unwrap();
    let projects_root = temp.path().join("System Store/services/projects");
    let repo = temp.path().join("work/alpha");
    std::fs::create_dir_all(&repo).unwrap();
    let binding = bind_project_dir(&projects_root, &repo, None).unwrap();

    let mut record = WorkstreamRecord::new(
        "nightly",
        "Scheduled audit",
        WorkstreamPersistence::Persistent,
    );
    record.state = WorkstreamState::Idle;
    upsert_workstream(&projects_root, &binding.project_key, record).unwrap();

    let lease = match StreamLeaseGuard::try_acquire(
        &projects_root,
        &binding.project_key,
        "nightly",
        StreamLeaseHolderKind::Cron,
        Some("nightly-wf"),
    )
    .unwrap()
    {
        StreamLeaseAcquireResult::Acquired(guard) => guard,
        StreamLeaseAcquireResult::Contention { .. } => panic!("expected lease"),
    };

    let create_cmd = || ProjectArgs {
        action: ProjectAction::Streams {
            path: None,
            create: Some("nightly".to_string()),
            scope: Some("replace".into()),
            persistence: CliWorkstreamPersistence::OneOff,
            write_mode: CliWorkstreamWriteMode::ReadOnly,
            archive: None,
            all: false,
            json: true,
        },
    };
    let err = run_with_projects_root(&projects_root, &repo, create_cmd()).unwrap_err();
    assert!(format!("{err:#}").contains("locked by"));
    let archive_cmd = || ProjectArgs {
        action: ProjectAction::Streams {
            path: None,
            create: None,
            scope: None,
            persistence: CliWorkstreamPersistence::Persistent,
            write_mode: CliWorkstreamWriteMode::ReadOnly,
            archive: Some("nightly".to_string()),
            all: false,
            json: true,
        },
    };
    let err = run_with_projects_root(&projects_root, &repo, archive_cmd()).unwrap_err();
    assert!(format!("{err:#}").contains("locked by"), "{err:#}");
    let ledger = load_project_ledger(&projects_root, &binding.project_key).unwrap();
    assert_eq!(ledger.active_streams().len(), 1);

    drop(lease);
    run_with_projects_root(&projects_root, &repo, archive_cmd()).unwrap();
    let ledger = load_project_ledger(&projects_root, &binding.project_key).unwrap();
    assert_eq!(ledger.active_streams().len(), 0);
    assert_eq!(ledger.archived_streams().len(), 1);
    let err = run_with_projects_root(&projects_root, &repo, create_cmd()).unwrap_err();
    assert!(format!("{err:#}").contains("already exists"));
    assert_eq!(
        load_project_ledger(&projects_root, &binding.project_key).unwrap(),
        ledger
    );
}

#[test]
fn project_unbind_supports_key_existing_path_and_deleted_path() {
    let temp = tempfile::tempdir().unwrap();
    let projects_root = temp.path().join("System Store/services/projects");
    let repo_a = temp.path().join("work/alpha");
    let repo_b = temp.path().join("work/beta");
    let repo_c = temp.path().join("work/gamma");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();
    std::fs::create_dir_all(&repo_c).unwrap();

    let bind_a = bind_project_dir(&projects_root, &repo_a, None).unwrap();
    let _bind_b = bind_project_dir(&projects_root, &repo_b, None).unwrap();
    let bind_c = bind_project_dir(&projects_root, &repo_c, None).unwrap();

    // 1. Unbind by --key
    let out_a = run_with_projects_root(
        &projects_root,
        temp.path(),
        ProjectArgs {
            action: ProjectAction::Unbind {
                path: None,
                project_key: Some(bind_a.project_key.clone()),
                json: true,
            },
        },
    )
    .unwrap();
    let json_a: serde_json::Value = serde_json::from_str(&out_a).unwrap();
    assert_eq!(json_a["project_key"], bind_a.project_key);
    assert_eq!(json_a["unbound"], true);

    // 2. Unbind by existing path
    let out_b = run_with_projects_root(
        &projects_root,
        temp.path(),
        ProjectArgs {
            action: ProjectAction::Unbind {
                path: Some(repo_b),
                project_key: None,
                json: true,
            },
        },
    )
    .unwrap();
    let json_b: serde_json::Value = serde_json::from_str(&out_b).unwrap();
    assert_eq!(json_b["unbound"], true);

    // 3. Unbind after directory deletion on disk
    let canonical_c = bind_c.canonical_root_path.clone();
    std::fs::remove_dir_all(&repo_c).unwrap();
    let out_c = run_with_projects_root(
        &projects_root,
        temp.path(),
        ProjectArgs {
            action: ProjectAction::Unbind {
                path: Some(canonical_c),
                project_key: None,
                json: true,
            },
        },
    )
    .unwrap();
    let json_c: serde_json::Value = serde_json::from_str(&out_c).unwrap();
    assert_eq!(json_c["project_key"], bind_c.project_key);
    assert_eq!(json_c["unbound"], true);

    // List is now empty
    let list_out = run_with_projects_root(
        &projects_root,
        temp.path(),
        ProjectArgs {
            action: ProjectAction::List { json: true },
        },
    )
    .unwrap();
    let list_json: serde_json::Value = serde_json::from_str(&list_out).unwrap();
    assert_eq!(list_json["projects"].as_array().unwrap().len(), 0);
}
