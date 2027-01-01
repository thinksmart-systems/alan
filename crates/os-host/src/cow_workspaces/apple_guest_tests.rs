//! Platform qualification with a real Apple VM and the Host's native CoW clone.
//! Run explicitly with an installed kernel and a locally cached arm64 Rust image.
use super::guest::stage_dependencies;
use super::*;
use crate::SystemStorePaths;
use alan_agent_engine::{
    Config, SpawnHostMount, SpawnMountAccess,
    tools::{Tool, ToolContext, ToolExecutionAuthority, ToolExecutionBinding},
};
use alan_ap::InProcessTransport;
use alan_kernel::{Access, LiveNamespace, MountFs, Namespace};
use alan_service_manager::githubfs::{GithubFs, MemoryGithubBackend};
use alan_tools::BashTool;
use serde_json::json;

#[test]
fn guest_packages_exclude_other_projects_credentials_and_links() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = SystemStorePaths::from_root(&tmp.path().join("store"))?;
    let project = tmp.path().join("project");
    let other = tmp.path().join("other");
    let out = tmp.path().join("out");
    for dir in [&project, &other, &out] {
        fs::create_dir(dir)?;
    }
    let root = store.guest_dependencies(&project, "microvm")?;
    fs::create_dir_all(&root)?;
    let secret = tmp.path().join("secret");
    fs::write(&secret, "host-only")?;
    let stage = || stage_dependencies(&store, &project, &out, "microvm");
    for name in [".npmrc", "credentials.toml", "pip.conf", ".secret.whl"] {
        fs::write(root.join(name), "do not copy")?;
        assert!(stage().is_err());
        fs::remove_file(root.join(name))?;
    }
    let package = root.join("sample.tgz");
    std::os::unix::fs::symlink(&secret, &package)?;
    assert!(stage().is_err());
    fs::remove_file(&package)?;
    fs::hard_link(&secret, &package)?;
    assert!(stage().is_err());
    fs::remove_file(&package)?;
    fs::write(&package, "reviewed")?;
    stage_dependencies(&store, &other, &out, "microvm")?;
    stage_dependencies(&store, &project, &out, "oci")?;
    assert_eq!(fs::read_dir(&out)?.count(), 0);
    stage()?;
    fs::write(&package, "next version")?;
    assert_eq!(fs::read(out.join("sample.tgz"))?, b"reviewed");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Apple container, a running service and the Rust guest image"]
async fn apple_guest_runs_alan_ap_tests_offline_in_a_private_clone() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("input");
    fs::create_dir_all(source.join("src"))?;
    // Stage exactly one dependency-free Alan module. Never export a checkout or
    // the developer's package caches to a platform qualification run.
    let module = concat!(
        include_str!("../../../ap/src/version.rs"),
        r#"
        #[test]
        fn no_direct_network() {
            use std::net::{TcpStream, UdpSocket};
            let dst = "192.0.2.1:443".parse().unwrap();
            let timeout = std::time::Duration::from_secs(1);
            assert!(TcpStream::connect_timeout(&dst, timeout).is_err());
            assert!(UdpSocket::bind("0.0.0.0:0").unwrap().connect(dst).is_err());
        }
        "#
    );
    fs::write(source.join("src/lib.rs"), module)?;
    fs::write(
        source.join("Cargo.toml"),
        "[package]\nname='alan-ap-probe'\nversion='0.0.0'\nedition='2024'\n",
    )?;
    fs::write(source.join(".env"), "must not be copied")?;
    fs::write(source.join("omitted.rs"), "outside the grant")?;
    let store = SystemStorePaths::from_root(&tmp.path().join("System Store"))?;
    let deps = store.guest_dependencies(&source.canonicalize()?, "microvm")?;
    fs::create_dir_all(&deps)?;
    for name in ["test.crate", "test.tgz", "test.whl"] {
        fs::write(deps.join(name), "reviewed")?;
    }
    let instance = store.instance_workspaces("apple-test")?;
    let (manager, _) = CowWorkspaceManager::new(CowWorkspaceConfig::new(store, "apple-test")?)?;
    let service = HostMountService::new(Arc::new(crate::host_mounts::NativeHostMountExportAdapter));
    let pid = Pid::new(42);
    let ns = LiveNamespace::new(Namespace::new());
    let parent = Pid::new(41);
    service.register_process(parent, LiveNamespace::new(Namespace::new()));
    let request = service.request_project_mount(parent, HostMountAccess::ReadOnly)?;
    let grant =
        crate::host_mounts::approve_host_mount(&service, &request, &source, "test", "user")?;
    service.register_child_process(
        parent,
        pid,
        ns.clone(),
        &[SpawnHostMount {
            grant: grant.id.clone(),
            target: grant.namespace_path.clone().into(),
            access: SpawnMountAccess::ReadOnly,
        }],
    )?;
    let port =
        CowWorkspaceIsolationAdapter::with_host_mount_and_pid(manager, service.clone(), parent);
    let binding = ToolExecutionBinding::awaiting_host_projection(
        grant.namespace_path.into(),
        tmp.path().join("scratch"),
    )
    .with_workspace_isolation(Some(Arc::new(port)));
    let ctx = ToolContext::from_binding(
        service.reconcile(pid.as_u64(), binding)?,
        Arc::new(Config::default()),
    )
    .with_namespace(
        pid.as_u64(),
        InProcessTransport::new(Arc::new(MountFs::new(ns.snapshot()))),
    );
    let check = |command: &str| {
        BashTool.execute(
            json!({
                "command":command,"isolation":"microvm","inputs":["Cargo.toml","src/lib.rs"]
            }),
            &ctx,
        )
    };
    let race = r#"
        set -e
        for path in /deps/test.*; do
          test "$(cat "$path")" = reviewed
          if (echo overwrite > "$path"); then exit 2; fi
        done
        for cache in "$CARGO_HOME" "$npm_config_store_dir" "$PIP_CACHE_DIR"; do
          test ! -e "$cache/poison"
          echo private >"$cache/poison"
        done
    "#;
    let (first, second) = tokio::try_join!(check(race), check(race))?;
    for result in [first, second] {
        assert_eq!(result["exit_code"], 0, "{result}");
    }
    for file in fs::read_dir(&deps)? {
        assert_eq!(fs::read(file?.path())?, b"reviewed");
    }
    let result = check(
        r#"
        set -e
        test "$PWD" = /workspace
        test -z "$(find .cache -name poison)"
        test ! -e .env && test ! -e omitted.rs || exit 1
        test -z "${ALAN_HOST_ONLY+x}"
        printf '\n// guest edit\n' >> src/lib.rs
        rustc --version
        cargo --version
        CARGO_TARGET_DIR=/tmp/target cargo test --offline --lib
    "#,
    )
    .await?;
    assert_eq!(result["exit_code"], 0, "{result}");
    assert_eq!(result["isolation"], "microvm");
    let stdout = result["stdout"].as_str().unwrap();
    eprintln!(
        "Guest {} image {}\n{stdout}",
        result["execution"]["actual"],
        super::guest::IMAGE
    );
    assert!(
        stdout.contains("rustc ") && stdout.contains("cargo "),
        "{stdout}"
    );
    assert!(
        stdout.contains("bump_increments_only_that_key ... ok")
            && stdout.contains("no_direct_network ... ok"),
        "{stdout}"
    );
    let mut inherited = ctx.clone();
    inherited.isolation = Some(alan_agent_protocol::ExecutionIsolation::Microvm);
    let result = BashTool.execute(
        json!({"command":"test $(uname -s) = Linux && exit 33","isolation":"sandbox","inputs":[]}),
        &inherited,
    ).await?;
    assert_eq!(
        result["execution"],
        json!({"required":"microvm","actual":"apple-microvm","workspace":"disposable CoW","services":[]})
    );
    assert_eq!(result["exit_code"], 33, "{result}");
    assert_eq!(result["isolation"], "microvm");
    assert_eq!(fs::read_to_string(source.join("src/lib.rs"))?, module);
    assert!(!source.join("Cargo.lock").exists());
    let has_tree = |suffix: &str| {
        fs::read_dir(&instance)
            .unwrap()
            .flatten()
            .any(|e| e.path().is_dir() && e.path().join(suffix).exists())
    };
    assert!(!has_tree(""));
    for command in ["yes verbose", "yes verbose >&2"] {
        let error = check(command).await.unwrap_err();
        assert!(
            error.to_string().contains("guest output exceeded"),
            "{error}"
        );
        assert!(!has_tree(""));
    }
    // Cancel only after the workload itself has started, not during image lookup.
    let mut pending = check("touch ready && sleep 90");
    let wait = |present: bool, suffix: &'static str| {
        let probe = &has_tree;
        tokio::time::timeout(std::time::Duration::from_secs(60), async move {
            while probe(suffix) != present {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
    };
    tokio::select! {
        result = &mut pending => panic!("guest exited before cancellation: {result:?}"),
        started = wait(true,"tree/ready") => started?,
    }
    drop(pending);
    wait(false, "").await?;
    ns.mount(
        "/mnt/github",
        InProcessTransport::new(Arc::new(GithubFs::new(
            Arc::new(MemoryGithubBackend::new()),
        ))),
        Access::ReadWrite,
    );
    ns.mount(
        "/mnt/metrics",
        InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::with_read_only_file(
            "summary.json",
            r#"{"workstream":42}"#,
        ))),
        Access::ReadOnly,
    );
    service.bind_guest_services(pid, &["/mnt/github".into(), "/mnt/metrics".into()])?;
    if cfg!(embedded_guest_mount) {
        let mut pending = check(
            r#"
            set -e
            test "$(cat /agent/self/pid)" = 42
            test "$(ls /mnt)" = "$(printf 'github\nmetrics')"
            grep -q workstream /mnt/metrics/summary.json
            grep -q watched_repos /mnt/github/status
            test ! -e /mnt/github/events
            test ! -e /mnt/llm && test ! -e /agent/root && test ! -e /run/alan/ap.sock || exit 7
            if (echo sync >>/mnt/github/ctl); then exit 8; fi
            exec 3</mnt/github/status
            touch check-revocation
            while ! test -e revoked; do sleep 0.1; done
            if cat <&3; then exit 9; fi
            echo revoked
        "#,
        );
        tokio::select! {
            result = &mut pending => panic!("exited before service revocation: {result:?}"),
            started = wait(true, "tree/check-revocation") => started?,
        }
        ns.unmount("/mnt/github");
        for entry in fs::read_dir(&instance)? {
            let tree = entry?.path().join("tree");
            if tree.join("check-revocation").exists() {
                fs::write(tree.join("revoked"), b"ok")?;
            }
        }
        let result = pending.await?;
        assert_eq!(result["exit_code"], 0, "{result}");
        assert_eq!(result["stdout"], "revoked\n", "{result}");
        let mut services = result["execution"]["services"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect::<Vec<_>>();
        services.sort();
        assert_eq!(services, ["/agent/self", "/mnt/github", "/mnt/metrics"]);
        assert!(check("touch native").await.is_err());
    } else {
        assert!(
            check("touch native")
                .await
                .unwrap_err()
                .to_string()
                .contains("ALAN_GUEST_MOUNT")
        );
    }
    assert!(!has_tree(""));
    service.revoke(&grant.id, "test")?;
    assert!(check("touch native").await.is_err());
    assert!(!source.join("native").exists());
    Ok(())
}
