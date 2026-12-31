use super::*;
use crate::{
    FileserverMountAccess, LocalEntryService, PackageService, ProcessLaunchContext,
    RootActivationOptions, RootBindingMode,
};
use alan_agent_engine::runtime::mcp::McpInbox;
use alan_agent_engine::tools::McpProposalError;
use alan_agent_engine::{
    AgentProcessConfig, AgentRuntimeStoreBindings, ProjectStartupContext, bind_project_dir,
};
use alan_ap::InProcessTransport;
use alan_kernel::{LiveNamespace, MountFs, Namespace, ProcFs};
use alan_shell::Shell;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn codemode_mcp_proposal_port_rejects_drifted_schema_before_reserve_and_mints_fresh_uuids() {
    let fixture = Arc::new(Fixture::default());
    fixture.unique.store(true, Ordering::Release);
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let pkg_dir = tempfile::tempdir().unwrap();
    let service = PackageService::open(home.path().join("packages")).unwrap();
    install(&fixture, &service, &pkg_dir).await;
    service
        .bind_for_root(
            "fixture",
            RootBindingMode::Active,
            Some(RootActivationOptions {
                access: FileserverMountAccess::ReadWrite,
                allow_network: false,
                ..Default::default()
            }),
        )
        .unwrap();
    let grant = service.root_binding("fixture").unwrap().unwrap();

    let mut context = ProcessLaunchContext::root();
    let mut namespace = Namespace::new();
    let login = LocalEntryService::new(ProcFs::new(), LiveNamespace::new(Namespace::new()));
    binding::stage(&service, &grant, &namespace, &login, &mut context).unwrap();
    let path = "/mnt/mcp/demo";
    context
        .mcp_mounts
        .get_mut(path)
        .unwrap()
        .mount(&mut namespace, path)
        .unwrap();

    // Attach a live Root Owner so Port::prepare_effect is authorized.
    let projects = home.path().join("projects");
    let proj_binding = bind_project_dir(&projects, project.path(), None).unwrap();
    let metadata_dir = home.path().join("metadata");
    std::fs::create_dir_all(&metadata_dir).unwrap();
    let mut process = AgentProcessConfig::default();
    process.set_project_startup_context(Some(
        ProjectStartupContext::load_read_only(&projects, &proj_binding).unwrap(),
    ));
    process.store_bindings = Some(AgentRuntimeStoreBindings {
        rollouts: home.path().join("rollouts"),
        metadata: metadata_dir.clone(),
        checkpoints: home.path().join("checkpoints"),
        tmp: home.path().join("tmp"),
        cache: home.path().join("cache"),
    });
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    binding::attach_tx_for_test(&context, &process, McpInbox::default(), &tx);

    let shell = Shell::new(InProcessTransport::new(Arc::new(MountFs::new(
        namespace.clone(),
    ))));
    let metadata: Value = serde_json::from_slice(
        &shell
            .cat("/mnt/mcp/demo/tools/a_b/metadata.json")
            .await
            .unwrap(),
    )
    .unwrap();
    let live_rev = metadata["schema_revision"].as_str().unwrap().to_string();
    let stale_rev = "0".repeat(64);
    assert_ne!(live_rev, stale_rev);

    let port = binding::proposal_port(&context.mcp_mounts);
    let effects_dir = metadata_dir.join("mcp-effects");

    // 1. Drifted schema_revision fails closed BEFORE reserve_effect and BEFORE remote I/O.
    let drift_err = port
        .prepare_effect("demo", "a_b", &stale_rev, json!({"k": "v"}))
        .await
        .err()
        .expect("drifted schema_revision must fail");
    assert!(
        matches!(drift_err, McpProposalError::SchemaDrift { .. }),
        "expected SchemaDrift, got {drift_err:?}"
    );
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 0);
    assert!(
        !effects_dir.exists(),
        "drifted schema_revision must reject before creating mcp-effects reservation"
    );

    // 2. Delegated child (discovery-only / ReadOnly) fails closed with ServerUnavailable.
    let mut child_ctx = context.child();
    let _child_ns = binding::delegated(&mut child_ctx, &namespace, &[path.into()]).unwrap();
    let child_port = binding::proposal_port(&child_ctx.mcp_mounts);
    let child_err = child_port
        .prepare_effect("demo", "a_b", &live_rev, json!({}))
        .await
        .err()
        .expect("discovery-only delegated child must fail closed");
    assert!(
        matches!(child_err, McpProposalError::ServerUnavailable { .. }),
        "expected ServerUnavailable, got {child_err:?}"
    );
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 0);

    // 3. Valid proposals mint distinct fresh Host-owned Uuid effect_ids and write receipts.
    let effect_a = port
        .prepare_effect("demo", "a_b", &live_rev, json!({"step": 1}))
        .await
        .expect("prepare effect A");
    let effect_b = port
        .prepare_effect("demo", "a_b", &live_rev, json!({"step": 1}))
        .await
        .expect("prepare effect B");
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 0);

    assert!(effect_a.dispatch().await.expect("dispatch A"));
    assert!(effect_b.dispatch().await.expect("dispatch B"));
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 2);

    let receipt_files: Vec<_> = std::fs::read_dir(&effects_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        receipt_files.len(),
        2,
        "each proposal must mint a distinct Host-owned Uuid receipt: {receipt_files:?}"
    );

    // 4. Schema drift AFTER prepare_effect (e.g. while paused at HITE Yield) fails closed
    //    before reserve_effect and remote I/O when dispatch runs.
    let effect_c = port
        .prepare_effect("demo", "a_b", &live_rev, json!({"step": 3}))
        .await
        .expect("prepare effect C");
    fixture.hidden.store(true, Ordering::Release);
    assert!(
        effect_c.dispatch().await.is_err(),
        "tool disappearing during HITE Yield pause must fail closed before reserve_effect"
    );
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 2);
    let receipt_files_after: Vec<_> = std::fs::read_dir(&effects_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        receipt_files_after.len(),
        2,
        "failed post-pause validation must not reserve an mcp-effects receipt"
    );
}
