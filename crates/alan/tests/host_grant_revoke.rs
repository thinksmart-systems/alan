//! CLI receipts and native command lifetime against isolated, mock-backed Hosts only.
#![cfg(unix)]
#![allow(clippy::unwrap_used, reason = "test fixtures fail fast")]

use alan_agent_engine::tools::{ToolExecutionAuthority, ToolExecutionBinding};
use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry};
use alan_llm::MockLlmProvider;
use alan_os_host::{
    AlanOsHost, HostBootConfig, HostCommandPlane, HostEndpointPaths, SavedProjectGrantStore,
    SystemStorePaths,
};
use alan_service_manager::HostMountAccess;
use std::path::PathBuf;
use std::time::Duration;

struct Fixture {
    _root: tempfile::TempDir,
    home: PathBuf,
    data: PathBuf,
    store: SavedProjectGrantStore,
    project: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let home = root.path().canonicalize().unwrap();
        let data = home.join("Library/Application Support");
        let store = SavedProjectGrantStore::from_path(
            SystemStorePaths::from_data_dir(&data)
                .unwrap()
                .host_mount_grants()
                .unwrap(),
        );
        let project = home.join("project");
        std::fs::create_dir(&project).unwrap();
        for id in ["one", "two"] {
            store
                .save_grant(id, &project, HostMountAccess::ReadWrite, None, vec![])
                .unwrap();
        }
        Self {
            _root: root,
            home,
            data,
            store,
            project,
        }
    }

    fn paths(&self, explicit: bool) -> HostEndpointPaths {
        if explicit {
            return HostEndpointPaths::from_runtime_dir(&self.home.join("explicit")).unwrap();
        }
        #[cfg(target_os = "macos")]
        let root = self.data.join("Alan/run");
        #[cfg(not(target_os = "macos"))]
        let root = self.home.join("alan/run");
        HostEndpointPaths::from_endpoint_dir(&root).unwrap()
    }

    async fn boot(&self, explicit: bool) -> AlanOsHost {
        let config = HostBootConfig::ephemeral(
            AgentProcessConfig::default(),
            LlmClient::new(MockLlmProvider::new()),
            ToolRegistry::new(),
        )
        .with_saved_grant_store_path(self.store.path().into())
        .with_saved_grants(vec!["one".into(), "two".into()]);
        AlanOsHost::boot(config, self.paths(explicit))
            .await
            .unwrap()
    }

    async fn revoke(&self, explicit: bool, expected: &str) -> serde_json::Value {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_alan"));
        command
            .env_clear()
            .current_dir(&self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("ALAN_NO_UPDATE_CHECK", "1")
            .env("HOME", &self.home)
            .env("TMPDIR", &self.home)
            .env("XDG_DATA_HOME", &self.data)
            .env("XDG_RUNTIME_DIR", &self.home)
            .args(["host", "grant", "revoke", "one", "--json"]);
        if explicit {
            command.env("ALAN_INSTANCE_RUNTIME_DIR", self.home.join("explicit"));
        }
        let output = command.kill_on_drop(true).output().await.unwrap();
        assert_eq!(
            output.status.success(),
            expected != "unconfirmed",
            "{output:?}"
        );
        let receipt: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(receipt["saved"], "revoked");
        assert_eq!(receipt["live"], expected, "{receipt}");
        assert_eq!(receipt["revision"], 2);
        assert_eq!(receipt["live_error"].is_string(), expected == "unconfirmed");
        assert!(self.store.get_grant("one").unwrap().revoked);
        assert!(!self.store.get_grant("two").unwrap().revoked);
        receipt
    }
}

#[tokio::test]
async fn host_grant_revoke_only_drains_the_selected_host_and_export() {
    for explicit in [false, true] {
        let fixture = Fixture::new();
        let selected = fixture.boot(explicit).await;
        let unselected = fixture.boot(!explicit).await;
        let service = selected.host_mount_service();
        let pid = selected.root_pid().as_u64();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(selected.serve_until(async {
            let _ = stopped.await;
        }));
        let control = HostCommandPlane::new(fixture.paths(explicit));
        // A delayed retry must not target an equal or newer live revision.
        assert!(!control.revoke_saved_host_mount("one", 1).await.unwrap());
        let shell = |id: &str| {
            let binding = ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from(format!("/mnt/grants/{id}")),
                fixture.home.join("scratch"),
            );
            service
                .reconcile(pid, binding)
                .unwrap()
                .adapter()
                .unwrap()
                .shell_sandbox()
                .unwrap()
        };
        let stale = shell("one");
        // Two independent grants point at the very same native directory.
        let start = |id: &'static str| {
            let sandbox = shell(id);
            let cwd = fixture.project.clone();
            tokio::spawn(async move {
                sandbox
                    .exec(
                        &format!("printf ready > {id}; sleep 30; printf late > late"),
                        &cwd,
                    )
                    .await
            })
        };
        let first = start("one");
        let other = start("two");
        tokio::time::timeout(Duration::from_secs(10), async {
            while !fixture.project.join("one").exists() || !fixture.project.join("two").exists() {
                assert!(!first.is_finished() && !other.is_finished());
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        fixture.revoke(explicit, "revoked").await;
        assert!(first.await.unwrap().is_err());
        assert!(
            stale
                .exec("printf late > late", &fixture.project)
                .await
                .is_err()
        );
        assert!(!fixture.project.join("late").exists());
        fixture.revoke(explicit, "inactive").await;
        assert!(!service.grant_record("one").unwrap().active);
        assert!(service.grant_record("two").unwrap().active);
        assert!(
            unselected
                .host_mount_service()
                .grant_record("one")
                .unwrap()
                .active
        );
        assert!(!other.is_finished());
        control.revoke_host_mount("two").await.unwrap();
        assert!(other.await.unwrap().is_err());
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
        unselected
            .serve_until(std::future::ready(()))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn host_grant_revoke_reports_offline_timeout_and_connection_failure() {
    for explicit in [false, true] {
        Fixture::new().revoke(explicit, "offline").await;
        let fixture = Fixture::new();
        let host = fixture.boot(explicit).await;
        // The singleton is live but no request is accepted yet.
        let timeout = fixture.revoke(explicit, "unconfirmed").await;
        assert!(
            timeout["live_error"]
                .as_str()
                .unwrap()
                .contains("timed out")
        );
        assert!(
            host.host_mount_service()
                .grant_record("one")
                .unwrap()
                .active
        );
        std::fs::remove_file(fixture.paths(explicit).socket).unwrap();
        let disconnected = fixture.revoke(explicit, "unconfirmed").await;
        assert_ne!(disconnected["live_error"], timeout["live_error"]);
        host.serve_until(std::future::ready(())).await.unwrap();
    }
}
