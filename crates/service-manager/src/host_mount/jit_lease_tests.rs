use super::*;
use alan_ap::{Fid, FileServer, InProcessTransport, OpenMode, Request, Response};
use alan_hostfs::{HostDirAccess, HostDirFs, HostDirPolicy};
use alan_kernel::{MountFs, Namespace};
use std::any::Any;

struct TestWorkstationExport {
    root: PathBuf,
    tree: Arc<HostDirFs>,
    is_default_home: bool,
}

impl std::fmt::Debug for TestWorkstationExport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestWorkstationExport")
            .field("root", &self.root)
            .field("is_default_home", &self.is_default_home)
            .finish()
    }
}

impl TestWorkstationExport {
    fn new(root: PathBuf, is_default_home: bool) -> Self {
        let policy = HostDirPolicy::for_host_mount(&root, &[], &[".git", ".alan", ".agents"]);
        let tree = Arc::new(
            HostDirFs::new(&root, HostDirAccess::ReadOnly)
                .unwrap()
                .with_policy(policy),
        );
        Self {
            root,
            tree,
            is_default_home,
        }
    }
}

impl super::super::HostMountExport for TestWorkstationExport {
    fn file_tree(&self) -> InProcessTransport {
        let server: Arc<dyn FileServer> = self.tree.clone();
        InProcessTransport::new(server)
    }

    fn file_tree_for_process(&self, pid: u64) -> InProcessTransport {
        InProcessTransport::new(self.tree.scoped_for_caller(pid))
    }

    fn revoke(&self) {
        self.tree.revoke();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn is_layer1_excluded(&self, relative_path: &[String]) -> bool {
        self.tree.is_layer1_excluded(relative_path)
    }

    fn is_layer2_redacted(&self, relative_path: &[String]) -> bool {
        self.tree.is_layer2_redacted(relative_path)
    }

    fn is_default_home_workstation_root(&self) -> bool {
        self.is_default_home
    }

    fn derive_workstation_read_only_subtree(
        &self,
        _namespace_path: &str,
        relative_path: &[String],
    ) -> std::result::Result<Arc<dyn super::super::HostMountExport>, ErrorCode> {
        let mut path = self.root.clone();
        for seg in relative_path {
            path.push(seg);
        }
        if !path.exists() {
            return Err(ErrorCode::NotFound);
        }
        if !path.is_dir() {
            return Err(ErrorCode::NotDirectory);
        }
        Ok(Arc::new(Self::new(path, false)))
    }
}

async fn submit_clone_request(
    service: &Arc<HostMountService>,
    pid: u64,
    namespace_path: &str,
    access: &str,
) -> std::result::Result<String, ErrorCode> {
    let transport = InProcessTransport::new(service.file_server_for_process(pid));
    transport
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(1),
            names: vec!["requests".into(), "clone".into()],
        })
        .await?;
    transport
        .call(Request::Open {
            fid: Fid::new(1),
            mode: OpenMode::ReadWrite,
        })
        .await?;
    let Response::Read { data } = transport
        .call(Request::Read {
            fid: Fid::new(1),
            offset: 0,
            count: 128,
        })
        .await?
    else {
        return Err(ErrorCode::Io);
    };
    let req_id = String::from_utf8(data).map_err(|_| ErrorCode::Io)?;
    let doc = serde_json::to_vec(&serde_json::json!({
        "namespace_path": namespace_path,
        "access": access,
        "reason": "jit lease unit test",
    }))
    .map_err(|_| ErrorCode::Io)?;
    transport
        .call(Request::Write {
            fid: Fid::new(1),
            offset: 0,
            data: doc,
        })
        .await?;
    transport.call(Request::Clunk { fid: Fid::new(1) }).await?;
    Ok(req_id)
}

#[tokio::test]
async fn monotonic_origin_narrowing_and_lifecycle_revocation_hold_fail_closed() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("Developer/alpha")).unwrap();
    std::fs::write(
        home.path().join("Developer/alpha/lib.rs"),
        "pub fn ok() {}\n",
    )
    .unwrap();

    let service = HostMountService::unavailable();
    let root_ns = LiveNamespace::new(Namespace::new());
    service.register_process_with_origin(Pid::new(1), root_ns, ProcessLaunchOrigin::UserInitiated);
    service
        .project_workstation_read_root(
            Pid::new(1),
            Arc::new(TestWorkstationExport::new(home.path().to_path_buf(), true)),
        )
        .unwrap();

    // User-initiated child gets immediate JIT RO Lease.
    let user_ws_ns = LiveNamespace::new(Namespace::new());
    service
        .register_child_process_with_origin(
            Pid::new(1),
            Pid::new(2),
            user_ws_ns.clone(),
            &[],
            ProcessLaunchOrigin::UserInitiated,
        )
        .unwrap();
    let lease_id =
        submit_clone_request(&service, 2, "/mnt/workstation/Developer/alpha", "read_only")
            .await
            .unwrap();
    let snap = service.request_snapshot(&lease_id).unwrap();
    assert_eq!(snap.status, HostMountStatus::Approved);
    assert_eq!(snap.grant.as_deref(), Some(lease_id.as_str()));
    let grant = service.grant_record(&lease_id).unwrap();
    assert_eq!(grant.provenance, JIT_RO_LEASE_PROVENANCE);
    assert_eq!(grant.owner_pid, Some(2));
    assert!(grant.active);

    // Open a fid through the lease, then unregister Workstream PID 2 -> immediate invalidation.
    let root = InProcessTransport::new(Arc::new(MountFs::from_live_namespace(user_ws_ns)));
    let fid = Fid::new(50);
    root.call(Request::Walk {
        fid: Fid::ROOT,
        newfid: fid,
        names: vec![
            "mnt".into(),
            "workstation".into(),
            "Developer".into(),
            "alpha".into(),
            "lib.rs".into(),
        ],
    })
    .await
    .unwrap();
    root.call(Request::Open {
        fid,
        mode: OpenMode::Read,
    })
    .await
    .unwrap();
    service.unregister_process(Pid::new(2));
    assert!(!service.grant_record(&lease_id).unwrap().active);
    assert_eq!(
        root.call(Request::Read {
            fid,
            offset: 0,
            count: 64,
        })
        .await,
        Err(ErrorCode::NoAccess)
    );

    // ExternalTrigger worker (and any child it spawns) is refused automatic JIT RO Lease.
    let auto_ns = LiveNamespace::new(Namespace::new());
    service
        .register_child_process_with_origin(
            Pid::new(1),
            Pid::new(3),
            auto_ns,
            &[],
            ProcessLaunchOrigin::ExternalTrigger,
        )
        .unwrap();
    let child_of_auto_ns = LiveNamespace::new(Namespace::new());
    service
        .register_child_process_with_origin(
            Pid::new(3),
            Pid::new(4),
            child_of_auto_ns,
            &[],
            ProcessLaunchOrigin::UserInitiated,
        )
        .unwrap();
    assert_eq!(
        service.process_launch_origin(Pid::new(4)),
        Some(ProcessLaunchOrigin::ExternalTrigger)
    );
    for pid in [3, 4] {
        let pending_id = submit_clone_request(
            &service,
            pid,
            "/mnt/workstation/Developer/alpha",
            "read_only",
        )
        .await
        .unwrap();
        let snap = service.request_snapshot(&pending_id).unwrap();
        assert_eq!(snap.status, HostMountStatus::Pending);
        assert!(snap.grant.is_none());
    }
}

#[tokio::test]
async fn workstation_layer1_rejection_emits_reject_secret_guard_audit() {
    let dir = tempfile::tempdir().unwrap();
    let service = HostMountService::unavailable();
    service.register_process(Pid::new(1), LiveNamespace::new(Namespace::new()));
    let export = Arc::new(TestWorkstationExport::new(dir.path().to_path_buf(), false));
    service
        .project_workstation_read_root(Pid::new(1), export)
        .unwrap();

    assert_eq!(
        submit_clone_request(&service, 1, "/mnt/workstation/.ssh", "read_only").await,
        Err(ErrorCode::NoAccess)
    );
    let audit = service.state.lock().unwrap().audit.clone();
    assert!(
        audit
            .iter()
            .any(|entry| entry.action == "reject_secret_guard"
                && entry.affected_processes == vec![1]),
        "expected reject_secret_guard audit entry, got: {audit:?}"
    );
}

#[tokio::test]
async fn backing_conflict_rejects_jit_lease_and_approve_export_cleanly() {
    #[derive(Debug)]
    struct RejectAdditionalAdapter;
    impl super::super::HostMountExportAdapter for RejectAdditionalAdapter {
        fn tool_execution_adapter(
            &self,
            _projections: &[super::super::HostMountToolProjection],
            _requested_namespace_cwd: &std::path::Path,
        ) -> anyhow::Result<Arc<dyn alan_agent_engine::tools::ToolExecutionAdapter>> {
            anyhow::bail!("unused in test")
        }
        fn validate_additional_projection(
            &self,
            existing: &[super::super::HostMountToolProjection],
            _candidate: &super::super::HostMountToolProjection,
        ) -> anyhow::Result<()> {
            if !existing.is_empty() {
                anyhow::bail!("simulated overlapping native backing conflict");
            }
            Ok(())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("Developer/alpha")).unwrap();
    std::fs::create_dir_all(dir.path().join("Developer/beta")).unwrap();

    let service = HostMountService::new(Arc::new(RejectAdditionalAdapter));
    service.register_process(Pid::new(1), LiveNamespace::new(Namespace::new()));
    let ws = Arc::new(TestWorkstationExport::new(dir.path().to_path_buf(), false));
    service
        .project_workstation_read_root(Pid::new(1), ws)
        .unwrap();

    let child_ns = LiveNamespace::new(Namespace::new());
    service
        .register_child_process_with_origin(
            Pid::new(1),
            Pid::new(2),
            child_ns,
            &[],
            ProcessLaunchOrigin::UserInitiated,
        )
        .unwrap();

    let first_export = Arc::new(TestWorkstationExport::new(
        dir.path().join("Developer/alpha"),
        false,
    ));
    service
        .grant_direct_with_scopes(
            Pid::new(2),
            "existing-rw".to_string(),
            "alpha".to_string(),
            "/mnt/project".to_string(),
            HostMountAccess::ReadWrite,
            first_export,
            "test",
            Vec::new(),
        )
        .unwrap();

    // 1. JIT RO lease with backing conflict fails cleanly as BadRequest without enqueuing pending Yield.
    assert_eq!(
        submit_clone_request(&service, 2, "/mnt/workstation/Developer/alpha", "read_only").await,
        Err(ErrorCode::BadRequest)
    );
    assert!(
        service
            .state
            .lock()
            .unwrap()
            .requests
            .values()
            .all(|entry| entry.status != HostMountStatus::Pending),
        "backing conflict must not enqueue a dead-end pending human Yield"
    );

    // 2. Direct `approve_export` with a conflicting additional projection fails in `project` cleanly.
    let req_id = submit_clone_request(&service, 2, "/mnt/docs", "read_only")
        .await
        .unwrap();
    let conflicting_export = Arc::new(TestWorkstationExport::new(
        dir.path().join("Developer/beta"),
        false,
    ));
    let err = service
        .approve_export(&req_id, conflicting_export, "test", "local-user")
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("simulated overlapping native backing conflict"),
        "{err}"
    );
    assert_eq!(
        service.request_snapshot(&req_id).unwrap().status,
        HostMountStatus::Failed
    );
    assert!(service.grant_record(&req_id).is_none());
}

#[tokio::test]
async fn secret_read_override_rollback_revokes_permit_when_grant_deactivates_mid_approval() {
    struct DeactivatingGrantExport {
        tree: Arc<HostDirFs>,
        service: Arc<HostMountService>,
        grant_id: String,
        _dir: tempfile::TempDir,
    }
    impl std::fmt::Debug for DeactivatingGrantExport {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("DeactivatingGrantExport")
        }
    }
    impl super::super::HostMountExport for DeactivatingGrantExport {
        fn file_tree(&self) -> InProcessTransport {
            InProcessTransport::new(self.tree.clone())
        }
        fn file_tree_for_process(&self, pid: u64) -> InProcessTransport {
            InProcessTransport::new(self.tree.scoped_for_caller(pid))
        }
        fn revoke(&self) {}
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn is_layer2_redacted(&self, rel: &[String]) -> bool {
            self.tree.is_layer2_redacted(rel)
        }
        fn grant_single_use_secret_read(&self, pid: u64, rel: &[String]) -> Result<(), ErrorCode> {
            self.tree
                .grant_single_use_secret_read_for_caller(pid, rel)?;
            self.service
                .revoke(&self.grant_id, "concurrent-revoke")
                .unwrap();
            Ok(())
        }
        fn revoke_single_use_secret_read(&self, pid: u64, rel: &[String]) {
            self.tree.revoke_single_use_secret_read_for_caller(pid, rel);
        }
    }

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".env"), "ROLLBACK_SECRET=1\n").unwrap();
    let tree = Arc::new(
        HostDirFs::new(dir.path(), HostDirAccess::ReadOnly)
            .unwrap()
            .with_policy(HostDirPolicy::for_host_mount(
                dir.path(),
                &[],
                &[".git", ".alan", ".agents"],
            )),
    );
    let service = HostMountService::unavailable();
    service.register_process(Pid::new(9), LiveNamespace::new(Namespace::new()));
    let export = Arc::new(DeactivatingGrantExport {
        tree: Arc::clone(&tree),
        service: Arc::clone(&service),
        grant_id: "g-race".to_string(),
        _dir: dir,
    });
    service
        .grant_direct_with_scopes(
            Pid::new(9),
            "g-race".to_string(),
            "Project".to_string(),
            "/mnt/project".to_string(),
            HostMountAccess::ReadOnly,
            export,
            "test",
            Vec::new(),
        )
        .unwrap();
    let req_id = submit_clone_request(&service, 9, "/mnt/project/.env", "read_only")
        .await
        .unwrap();
    let err = service
        .approve_single_use_secret_read(&req_id, "local-user")
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("revoked during secret read approval")
    );
    let scoped = InProcessTransport::new(tree.scoped_for_caller(9));
    scoped
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(1),
            names: vec![".env".into()],
        })
        .await
        .unwrap();
    assert_eq!(
        scoped
            .call(Request::Open {
                fid: Fid::new(1),
                mode: OpenMode::Read,
            })
            .await,
        Err(ErrorCode::SecretRedacted)
    );
}
