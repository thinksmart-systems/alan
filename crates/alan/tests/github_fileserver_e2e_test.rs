#![cfg(unix)]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;

use alan::cli::q::{QAction, QArgs, run_with_service};
use alan_agent_engine::tools::{ReifiedMountAccess, SandboxHostMount, ToolRegistry};
use alan_agent_engine::{AgentProcessConfig, LlmClient};
use alan_ap::{ErrorCode, InProcessTransport};
use alan_kernel::{Access, LiveNamespace, MountFs, Namespace, SrvFs};
use alan_llm::MockLlmProvider;
use alan_service_manager::githubfs::{
    CreatedIssue, DispatchOutcome, GITHUB_MOUNT_PATH, GITHUB_SRV_HANDLE, GithubEventDispatcher,
    GithubIssueMeta, GithubStatusSnapshot, HUMAN_REVIEW_PORT, IssueKey, SkipReason,
    TriggerAllowlist, new_routefs_transport,
};
use alan_service_manager::{
    FileserverLaunchGrant, FileserverManager, PackageService, ProcessLaunchContext, ServiceManager,
    ServiceManagerConfig,
};
use alan_shell::Shell;

const SECRET_FIXTURE_TOKEN: &str = "ghp_e2e_secret_token_do_not_leak";

const FAKE_GH_SCRIPT: &str = concat!(
    "#!/usr/bin/env node\nconst scenario = 'fileserver';\n",
    include_str!("support/gh.cjs")
);

#[tokio::test]
async fn q_install_github_fileserver_start_mount_issue_write_and_routefs_dispatch_e2e() {
    let temp = tempfile::tempdir().unwrap();
    let pkg_store = temp.path().join("packages");
    let packages = PackageService::open(pkg_store.clone()).unwrap();
    let repo_packages =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../service-manager/packages");

    // 1. Install all three self-iteration Quartermaster packages via `alan q install` (`/bin/q`).
    for pkg_id in [
        "github-fileserver",
        "alan-self-iterate",
        "alan-release-prep",
    ] {
        let out = run_with_service(
            &packages,
            QArgs {
                action: QAction::Install {
                    name: None,
                    catalog_only: false,
                    allow_network: false,
                    expected_tree_sha256: None,
                    json: false,
                    source: repo_packages.join(pkg_id).to_string_lossy().into_owned(),
                },
            },
        )
        .await
        .unwrap();
        assert!(out.starts_with(&format!("installed {pkg_id}")), "{out}");
    }

    let inspect_out = run_with_service(
        &packages,
        QArgs {
            action: QAction::Inspect {
                package_id: "github-fileserver".to_string(),
                json: false,
            },
        },
    )
    .await
    .unwrap();
    assert!(inspect_out.contains("facets: "), "{inspect_out}");
    assert!(inspect_out.contains("fileserver"), "{inspect_out}");
    assert!(inspect_out.contains("service_id: github"), "{inspect_out}");
    assert!(
        inspect_out.contains("srv_handle: /srv/github"),
        "{inspect_out}"
    );
    assert!(
        inspect_out.contains("mount_path: /mnt/github"),
        "{inspect_out}"
    );

    let record = packages.resolve("github-fileserver").unwrap();
    assert!(record.facets.has_ap_services());

    // 2. Zero install-time authority: booting ServiceManager does NOT auto-start or publish /srv/github.
    let mut sm_cfg = ServiceManagerConfig::ephemeral(
        AgentProcessConfig::default(),
        ProcessLaunchContext::root(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    sm_cfg.package_store = Some(pkg_store.clone());
    let sm = ServiceManager::boot(sm_cfg).await.unwrap();
    let sm_shell = Shell::new(InProcessTransport::new(
        sm.local_entry().namespace_for_local_client(),
    ));
    let srv_entries = sm_shell.ls("/srv").await.unwrap();
    assert!(
        !srv_entries.contains(&GITHUB_SRV_HANDLE.to_string()),
        "q install must not auto-publish /srv/github: {srv_entries:?}"
    );
    assert_eq!(
        sm_shell.ls(GITHUB_MOUNT_PATH).await,
        Err(ErrorCode::NotFound)
    );
    sm.shutdown().await.unwrap();

    // 3. Explicit confined start via FileserverManager exercising `bin/githubfs` -> `alan __fileserver-github`.
    let fixture_dir = temp.path().join("gh-fixture");
    std::fs::create_dir_all(&fixture_dir).unwrap();
    let fake_gh_path = fixture_dir.join("gh");
    std::fs::write(&fake_gh_path, FAKE_GH_SCRIPT).unwrap();
    std::fs::set_permissions(&fake_gh_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    let srvfs = Arc::new(SrvFs::new());
    let fs_manager = FileserverManager::new(packages.clone(), srvfs.clone());

    let mut runtime_env = BTreeMap::new();
    runtime_env.insert(
        "ALAN_BIN".to_string(),
        env!("CARGO_BIN_EXE_alan").to_string(),
    );
    runtime_env.insert(
        "ALAN_GITHUBFS_GH_BIN".to_string(),
        fake_gh_path.display().to_string(),
    );
    let grant = FileserverLaunchGrant::new("github-fileserver")
        .with_mount_access(Access::ReadWrite)
        .with_allow_network(false)
        .with_host_mounts(vec![SandboxHostMount {
            namespace_path: PathBuf::from("/opt/gh-fixture"),
            host_path: fixture_dir.clone(),
            access: ReifiedMountAccess::ReadOnly,
        }])
        .with_runtime_env(runtime_env);

    let status = fs_manager.start(grant).await.unwrap();
    assert!(status.running);
    assert_eq!(status.service_id, GITHUB_SRV_HANDLE);
    assert_eq!(status.srv_path, "/srv/github");
    assert_eq!(status.mount_path, GITHUB_MOUNT_PATH);
    assert!(srvfs.lookup(GITHUB_SRV_HANDLE).await.is_some());

    // 4. Mount ReadOnly vs ReadWrite namespaces via FileserverManager.
    let ro_live = LiveNamespace::new(Namespace::new());
    fs_manager
        .mount_into_live_namespace(GITHUB_SRV_HANDLE, &ro_live, Access::ReadOnly)
        .await
        .unwrap();
    let ro_shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(ro_live),
    )));
    assert!(!ro_shell.stat("/mnt/github/ctl").await.unwrap().writable);
    assert_eq!(
        ro_shell.write("/mnt/github/ctl", b"watch acme/alan").await,
        Err(ErrorCode::NoAccess)
    );
    assert!(ro_shell.cat("/mnt/github/status").await.is_ok());

    let route_transport = new_routefs_transport();
    srvfs
        .post("route", route_transport.clone(), Access::ReadWrite)
        .await;
    let rw_live = LiveNamespace::new(Namespace::new());
    fs_manager
        .mount_into_live_namespace(GITHUB_SRV_HANDLE, &rw_live, Access::ReadWrite)
        .await
        .unwrap();
    rw_live.replace_mount("/mnt/route", route_transport, Access::ReadWrite);
    let rw_transport = InProcessTransport::new(Arc::new(MountFs::from_live_namespace(rw_live)));
    let rw_shell = Shell::new(rw_transport.clone());

    // 5. Watch `acme/alan`, create issue via `/mnt/github/repos/acme/alan/issues/new`, and verify receipt.
    rw_shell
        .write("/mnt/github/ctl", b"watch acme/alan")
        .await
        .unwrap();
    let initial_status: GithubStatusSnapshot =
        serde_json::from_slice(&rw_shell.cat("/mnt/github/status").await.unwrap()).unwrap();
    assert_eq!(initial_status.watched_repos, vec!["acme/alan"]);

    let issue_payload = serde_json::json!({
        "title": "Self-iteration E2E issue",
        "body": "Redacted diagnostics only",
        "labels": ["alan:auto"]
    });
    rw_shell
        .write(
            "/mnt/github/repos/acme/alan/issues/new",
            &serde_json::to_vec(&issue_payload).unwrap(),
        )
        .await
        .unwrap();
    let receipt: CreatedIssue = serde_json::from_slice(
        &rw_shell
            .cat("/mnt/github/repos/acme/alan/issues/new")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(receipt.number, 1);
    assert_eq!(receipt.url, "https://github.com/acme/alan/issues/1");

    let created_meta: GithubIssueMeta = serde_json::from_slice(
        &rw_shell
            .cat("/mnt/github/repos/acme/alan/issues/1/meta.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(created_meta.title, "Self-iteration E2E issue");
    let created_body = String::from_utf8(
        rw_shell
            .cat("/mnt/github/repos/acme/alan/issues/1/body.md")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(created_body, "Redacted diagnostics only");

    // Destructive PR merge verb fails closed while comment succeeds.
    assert_eq!(
        rw_shell
            .write("/mnt/github/repos/acme/alan/pulls/2/ctl", b"merge")
            .await,
        Err(ErrorCode::BadRequest)
    );
    rw_shell
        .write(
            "/mnt/github/repos/acme/alan/pulls/2/ctl",
            b"comment Verified without merge rights",
        )
        .await
        .unwrap();

    // 6. Sync events and dispatch `/mnt/github/events` -> `/mnt/route` with loop guards.
    let allowlist = TriggerAllowlist {
        allowed_repos: vec!["acme/alan".to_string()],
        allowed_actors: vec!["morris".to_string()],
        required_labels: vec!["alan:auto".to_string()],
        ignored_actors: vec!["alan-bot".to_string()],
        ignored_branch_prefixes: vec!["alan/".to_string()],
        max_concurrent: 1,
        max_retries: 1,
    };
    let mut dispatcher = GithubEventDispatcher::new(rw_transport, allowlist).unwrap();
    dispatcher.ensure_route_rules().await.unwrap();

    rw_shell.write("/mnt/github/ctl", b"sync").await.unwrap();
    let events_ndjson =
        String::from_utf8(rw_shell.cat("/mnt/github/events").await.unwrap()).unwrap();
    assert!(events_ndjson.contains("gh-evt-allow-1"), "{events_ndjson}");
    assert!(
        !events_ndjson.contains(SECRET_FIXTURE_TOKEN),
        "token leaked in events: {events_ndjson}"
    );

    let first_round = dispatcher.process_available_events().await.unwrap();
    assert_eq!(first_round.len(), 4, "{first_round:?}");
    assert!(matches!(
        first_round[0],
        DispatchOutcome::Skipped {
            reason: SkipReason::ActorNotAllowed,
            ..
        }
    ));
    assert!(matches!(
        first_round[1],
        DispatchOutcome::DispatchedWorker { attempt: 1, .. }
    ));
    assert!(matches!(
        first_round[2],
        DispatchOutcome::Skipped {
            reason: SkipReason::CoalescedActiveRun,
            ..
        }
    ));
    assert!(matches!(
        first_round[3],
        DispatchOutcome::QueuedConcurrencyCap { .. }
    ));

    let worker_port =
        String::from_utf8(rw_shell.cat("/mnt/route/ports/worker").await.unwrap()).unwrap();
    assert!(worker_port.contains("\"number\":1"), "{worker_port}");
    assert!(!worker_port.contains(SECRET_FIXTURE_TOKEN));

    // Completing issue #1 drains queued PR #2 into the worker slot, and a second sync retry
    // on issue #1 exceeds `max_retries = 1` and escalates to `/mnt/route/ports/human-review`.
    let drained = dispatcher
        .complete_run(&IssueKey::new("acme/alan", 1).into_coalesce())
        .await
        .unwrap();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        drained[0],
        DispatchOutcome::DispatchedWorker { attempt: 1, .. }
    ));
    assert!(
        dispatcher
            .complete_run(&alan_service_manager::githubfs::CoalesceKey::new(
                "acme/alan",
                2,
                Some("sha-2"),
            ))
            .await
            .unwrap()
            .is_empty()
    );

    rw_shell.write("/mnt/github/ctl", b"sync").await.unwrap();
    let second_round = dispatcher.process_available_events().await.unwrap();
    assert_eq!(second_round.len(), 1, "{second_round:?}");
    assert_eq!(
        second_round[0],
        DispatchOutcome::EscalatedHumanReview {
            event_id: "gh-evt-retry-1".to_string(),
            issue_key: IssueKey::new("acme/alan", 1),
            attempts: 1,
            reason: "retry cap exhausted (1/1)".to_string(),
        }
    );
    let human_review = String::from_utf8(
        rw_shell
            .cat(&format!("/mnt/route/ports/{HUMAN_REVIEW_PORT}"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(human_review.contains("\"number\":1"), "{human_review}");

    // Confirm fake Host token never leaked into status or bounded stderr logs.
    let final_status =
        String::from_utf8(rw_shell.cat("/mnt/github/status").await.unwrap()).unwrap();
    assert!(!final_status.contains(SECRET_FIXTURE_TOKEN));
    let stderr = fs_manager
        .recent_stderr(GITHUB_SRV_HANDLE)
        .await
        .unwrap_or_default();
    assert!(!stderr.contains(SECRET_FIXTURE_TOKEN));

    // 7. Stop cleanly and verify /srv/github unposted and /mnt/github removed.
    fs_manager.stop_all().await.unwrap();
    assert!(srvfs.lookup(GITHUB_SRV_HANDLE).await.is_none());
    assert_eq!(
        rw_shell.cat("/mnt/github/status").await,
        Err(ErrorCode::NotFound)
    );
}

trait IssueKeyCoalesceExt {
    fn into_coalesce(self) -> alan_service_manager::githubfs::CoalesceKey;
}

impl IssueKeyCoalesceExt for IssueKey {
    fn into_coalesce(self) -> alan_service_manager::githubfs::CoalesceKey {
        alan_service_manager::githubfs::CoalesceKey::new(&self.repo, self.number, None)
    }
}
