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
