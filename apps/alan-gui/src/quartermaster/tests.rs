//! Behavior-driven tests for the pure-`aP` Quartermaster (`/mnt/package`) Desktop Tile.

use std::sync::Arc;

use alan_ap::{Fid, FileKind, FileServer, InProcessTransport, reference::MemFs};
use alan_shell::Shell;
use nsh_core::prelude::*;
use nsh_ui_sdk::AgentChoice;
use nsh_ui_sdk::nsh_ui_agent::{AgentSnapshotOptions, IpcRequest};
use serde_json::json;

use crate::agent_bridge::{dispatch_external_ipc_request, ids, install_agent_bridge};
use crate::desktop::Target;
use crate::state::{SettingsTab, Store};

use super::ap_client::{
    parse_staged_preview_value, preview_mcp_json_local, read_installed_packages, read_manual,
    set_host_secret_with_runner, write_item_ctl,
};
use super::types::{
    BindingMode, FacetFilter, MountAccess, PackageCommandResultDto, QuartermasterState,
};

async fn create_tree(fs: &Arc<MemFs>, entries: &[(u64, u64, &str, FileKind)]) {
    for &(parent, child, name, kind) in entries {
        fs.create(Fid::new(parent), Fid::new(child), name, kind)
            .await
            .expect("create fixture node");
    }
    for &(_, child, _, _) in entries {
        fs.clunk(Fid::new(child)).await.expect("clunk fixture fid");
    }
}

async fn write_file_bytes(shell: &Shell, path: &str, bytes: &[u8]) {
    shell
        .write(path, bytes)
        .await
        .unwrap_or_else(|err| panic!("write fixture file {path}: {err:?}"));
}

async fn make_package_shell() -> Shell {
    let fs = Arc::new(MemFs::writable());
    create_tree(
        &fs,
        &[
            (0, 10, "mnt", FileKind::Dir),
            (10, 11, "package", FileKind::Dir),
            (11, 12, "ctl", FileKind::File),
            (11, 13, "events", FileKind::File),
            (11, 14, "result", FileKind::File),
            (11, 15, "installed", FileKind::Dir),
            // Package 1: github (MCP Bridge + Manuals + unpinned_runner + secret)
            (15, 20, "github", FileKind::Dir),
            (20, 21, "manifest.json", FileKind::File),
            (20, 22, "provenance.json", FileKind::File),
            (20, 23, "binding.json", FileKind::File),
            (20, 24, "status", FileKind::File),
            (20, 25, "ctl", FileKind::File),
            (20, 26, "man", FileKind::Dir),
            (26, 27, "github", FileKind::Dir),
            (27, 28, "SKILL.md", FileKind::File),
            // Package 2: deepseek (LLM Driver + CLI)
            (15, 30, "deepseek", FileKind::Dir),
            (30, 31, "manifest.json", FileKind::File),
            (30, 32, "provenance.json", FileKind::File),
            (30, 33, "binding.json", FileKind::File),
            (30, 34, "status", FileKind::File),
            (30, 35, "ctl", FileKind::File),
        ],
    )
    .await;

    let shell = Shell::new(InProcessTransport::new(fs));

    write_file_bytes(
        &shell,
        "/mnt/package/installed/github/manifest.json",
        br#"{
            "schema_version": 2,
            "id": "github",
            "ownership": "installed",
            "version": "1.2.0",
            "description": "GitHub issues & PRs bridge",
            "revision": "rev-gh-1",
            "materialized_fingerprint": "sha256:aaa111",
            "facets": {
                "manuals": [{
                    "skill_id": "github",
                    "root": "man/github",
                    "entry_file": "SKILL.md",
                    "synopsis": "GitHub repository tools"
                }],
                "commands": [],
                "services": [{
                    "id": "github",
                    "protocol": "mcp",
                    "description": "GitHub MCP bridge",
                    "transport": {
                        "type": "stdio",
                        "command": "npx",
                        "args": ["-y", "@modelcontextprotocol/server-github"],
                        "allow_network": true
                    },
                    "allow_network": true,
                    "network_domains": ["api.github.com"]
                }],
                "llm_drivers": []
            },
            "capability_bill": {
                "facet_tags": ["manuals", "fileserver", "mcp_bridge"],
                "mount_paths": ["/mnt/mcp/github"],
                "command_paths": [],
                "manual_paths": ["github/SKILL.md"],
                "allow_network": true,
                "network_domains": ["api.github.com"],
                "required_secrets": [
                    { "credential_id": "github_pat", "env": "GITHUB_TOKEN", "kind": "secret" }
                ],
                "risk_flags": ["unpinned_runner"]
            }
        }"#,
    )
    .await;
    write_file_bytes(
        &shell,
        "/mnt/package/installed/github/provenance.json",
        br#"{
            "source_kind": "mcp_json",
            "source_name": "mcp.json",
            "version": "1.2.0",
            "revision": "rev-gh-1",
            "tree_sha256": "aaa111"
        }"#,
    )
    .await;
    write_file_bytes(
        &shell,
        "/mnt/package/installed/github/binding.json",
        br#"{
            "package_id": "github",
            "mode": "active",
            "access": "read_only",
            "allow_network": true,
            "host_grant_ids": ["grant-repo-1"],
            "allowed_mounts": ["/mnt/host/repo"],
            "grant_dirs": [{"path": "/tmp/work", "access": "read_write"}],
            "allow_local_unix_sockets": true,
            "updated_at": "2026-12-25T08:00:00Z"
        }"#,
    )
    .await;
    write_file_bytes(
        &shell,
        "/mnt/package/installed/github/status",
        br#"{
            "package_id": "github",
            "ownership": "installed",
            "state": "installed",
            "revision": "rev-gh-1",
            "reference_count": 1,
            "binding_mode": "active",
            "risk_flags": ["unpinned_runner"],
            "secrets": [
                { "credential_id": "github_pat", "env": "GITHUB_TOKEN", "kind": "secret", "present": false }
            ]
        }"#,
    )
    .await;
    write_file_bytes(
        &shell,
        "/mnt/package/installed/github/man/github/SKILL.md",
        b"# GitHub Package\n\nUse `/mnt/mcp/github/tools` to inspect repositories.\n",
    )
    .await;

    write_file_bytes(
        &shell,
        "/mnt/package/installed/deepseek/manifest.json",
        br#"{
            "schema_version": 2,
            "id": "deepseek",
            "ownership": "installed",
            "version": "0.4.0",
            "description": "DeepSeek OpenAI-compatible LLM driver",
            "revision": "rev-ds-2",
            "materialized_fingerprint": "sha256:bbb222",
            "facets": {
                "manuals": [],
                "commands": [{ "name": "ds-check", "entrypoint": "bin/ds-check", "description": "Verify DeepSeek quota" }],
                "services": [],
                "llm_drivers": [{
                    "provider_id": "deepseek",
                    "protocol": "openai_chat_completions",
                    "display_name": "DeepSeek",
                    "default_base_url": "https://api.deepseek.com/v1"
                }]
            },
            "capability_bill": {
                "facet_tags": ["commands", "llm_driver"],
                "mount_paths": [],
                "command_paths": ["/bin/ds-check"],
                "manual_paths": [],
                "allow_network": true,
                "network_domains": ["api.deepseek.com"],
                "required_secrets": [
                    { "credential_id": "deepseek_api_key", "env": "DEEPSEEK_API_KEY", "kind": "secret" }
                ],
                "risk_flags": []
            }
        }"#,
    )
    .await;
    write_file_bytes(
        &shell,
        "/mnt/package/installed/deepseek/binding.json",
        br#"{
            "package_id": "deepseek",
            "mode": "catalog",
            "access": "read_only",
            "allow_network": false,
            "host_grant_ids": [],
            "allowed_mounts": [],
            "updated_at": "2026-12-25T08:00:00Z"
        }"#,
    )
    .await;
    write_file_bytes(
        &shell,
        "/mnt/package/installed/deepseek/status",
        br#"{
            "package_id": "deepseek",
            "ownership": "installed",
            "state": "installed",
            "revision": "rev-ds-2",
            "reference_count": 0,
            "binding_mode": "catalog",
            "risk_flags": [],
            "secrets": [
                { "credential_id": "deepseek_api_key", "env": "DEEPSEEK_API_KEY", "kind": "secret", "present": true }
            ]
        }"#,
    )
    .await;

    shell
}

#[tokio::test]
async fn pure_ap_client_projects_packages_manuals_and_writes_binding_ctl() {
    let shell = make_package_shell().await;
    let packages = read_installed_packages(&shell)
        .await
        .expect("read installed packages");
    assert_eq!(packages.len(), 2);

    let github = packages
        .iter()
        .find(|p| p.id == "github")
        .expect("github package");
    assert_eq!(github.effective_binding_mode(), BindingMode::Active);
    assert_eq!(github.binding.access, MountAccess::ReadOnly);
    assert!(github.has_unpinned_runner());
    assert!(github.missing_secret_count() > 0);
    assert_eq!(github.mount_paths(), vec!["/mnt/mcp/github".to_string()]);
    assert_eq!(github.manual_paths, vec!["github/SKILL.md".to_string()]);
    assert_eq!(
        github.binding.host_grant_ids,
        vec!["grant-repo-1".to_string()]
    );
    assert_eq!(
        github.binding.allowed_mounts,
        vec!["/mnt/host/repo".to_string()]
    );
    assert_eq!(github.provenance.source_name.as_deref(), Some("mcp.json"));
    assert_eq!(github.status.reference_count, 1);
    assert!(github.matches_facet(FacetFilter::McpBridge));
    assert!(github.matches_facet(FacetFilter::FileServer));
    assert!(github.matches_facet(FacetFilter::Manuals));
    assert!(!github.matches_facet(FacetFilter::LlmDriver));

    let deepseek = packages
        .iter()
        .find(|p| p.id == "deepseek")
        .expect("deepseek package");
    assert_eq!(deepseek.effective_binding_mode(), BindingMode::Catalog);
    assert!(!deepseek.has_unpinned_runner());
    assert_eq!(deepseek.missing_secret_count(), 0);
    assert!(deepseek.matches_facet(FacetFilter::LlmDriver));
    assert!(deepseek.matches_facet(FacetFilter::Commands));
    assert!(!deepseek.matches_facet(FacetFilter::McpBridge));

    // Read nested `/mnt/package/installed/github/man/github/SKILL.md` directly over aP.
    let manual = read_manual(&shell, "github", "github/SKILL.md")
        .await
        .expect("read manual over aP");
    assert!(manual.contains("# GitHub Package"));
    assert!(manual.contains("/mnt/mcp/github/tools"));

    // Mutate binding via `/mnt/package/installed/github/ctl` preserving host_grant_ids & allowed_mounts.
    write_item_ctl(
        &shell,
        "github",
        "req-bind-1",
        &json!({
            "request_id": "req-bind-1",
            "op": "set_binding",
            "mode": "active",
            "access": "read_write",
            "allow_network": true,
            "host_grant_ids": ["grant-repo-1"],
            "allowed_mounts": ["/mnt/host/repo"],
        }),
    )
    .await
    .expect("write item ctl");
    let ctl_written = shell
        .cat("/mnt/package/installed/github/ctl")
        .await
        .expect("ctl");
    let ctl_json: serde_json::Value = serde_json::from_slice(&ctl_written).expect("ctl json");
    assert_eq!(ctl_json["op"], "set_binding");
    assert_eq!(ctl_json["mode"], "active");
    assert_eq!(ctl_json["access"], "read_write");
    assert_eq!(ctl_json["host_grant_ids"], json!(["grant-repo-1"]));
    assert_eq!(ctl_json["allowed_mounts"], json!(["/mnt/host/repo"]));
    assert_eq!(ctl_json["request_id"], "req-bind-1");

    let state = QuartermasterState {
        packages: packages.clone(),
        ..Default::default()
    };
    let preserved = state.preserved_binding_grants("github");
    assert_eq!(preserved.host_grant_ids, vec!["grant-repo-1".to_string()]);
    assert_eq!(preserved.allowed_mounts, vec!["/mnt/host/repo".to_string()]);
    assert_eq!(
        preserved.grant_dirs,
        vec![super::types::FileserverGrantDirDto {
            path: "/tmp/work".into(),
            access: MountAccess::ReadWrite
        }]
    );
    assert!(preserved.allow_local_unix_sockets);
    let session = crate::client::Session {
        shell: shell.clone(),
        boot_id: "boot-set-binding".into(),
        runtime_dir: std::path::PathBuf::new(),
    };
    let dirty = tokio::sync::Notify::new();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    super::ap_client::handle_intent(
        &session,
        super::types::QuartermasterIntent {
            key: "boot-set-binding".into(),
            op: super::types::QuartermasterOp::SetBinding {
                package_id: "github".into(),
                mode: BindingMode::Active,
                access: MountAccess::ReadWrite,
                allow_network: true,
                grants: preserved,
            },
        },
        &dirty,
        &tx,
    )
    .await;
    assert!(matches!(
        rx.try_recv().expect("OpResult update"),
        crate::worker::Update::Quartermaster(super::types::QuartermasterUpdate::OpResult {
            ok: true,
            ..
        })
    ));
    let roundtrip_ctl: serde_json::Value = serde_json::from_slice(
        &shell
            .cat("/mnt/package/installed/github/ctl")
            .await
            .expect("roundtrip ctl"),
    )
    .expect("roundtrip ctl json");
    assert_eq!(roundtrip_ctl["host_grant_ids"], json!(["grant-repo-1"]));
    assert_eq!(roundtrip_ctl["allowed_mounts"], json!(["/mnt/host/repo"]));
    assert_eq!(
        roundtrip_ctl["grant_dirs"],
        json!([{"path": "/tmp/work", "access": "read_write"}])
    );
    assert_eq!(roundtrip_ctl["allow_local_unix_sockets"], json!(true));

    // Operational failures recorded in `/mnt/package/result[request_id]` surface their exact diagnostic.
    write_file_bytes(
        &shell,
        "/mnt/package/result",
        br#"{
            "req-fail-1": {
                "request_id": "req-fail-1",
                "action": "set_binding",
                "success": false,
                "message": "package does not declare outbound network"
            }
        }"#,
    )
    .await;
    let err = write_item_ctl(
        &shell,
        "github",
        "req-fail-1",
        &json!({ "request_id": "req-fail-1", "op": "set_binding", "mode": "active" }),
    )
    .await
    .expect_err("failed result must surface error");
    assert!(
        err.to_string()
            .contains("package does not declare outbound network"),
        "unexpected error: {err:#}"
    );
}

#[test]
fn quartermaster_filtering_and_mcp_json_preview_surface_unpinned_runner_risks() {
    let preview = preview_mcp_json_local(
        r#"{
            "mcpServers": {
                "filesystem": {
                    "command": "npx",
                    "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
                },
                "local-bin": {
                    "command": "/usr/local/bin/my-mcp",
                    "args": ["--stdio"],
                    "env": { "SERVICE_API_KEY": "sk-dummy-redacted" }
                }
            }
        }"#,
    )
    .expect("preview mcp.json");
    assert_eq!(preview.len(), 2);
    let fs_pkg = preview
        .iter()
        .find(|item| item.package_id == "filesystem")
        .expect("filesystem entry");
    assert!(fs_pkg.has_unpinned_runner());
    assert!(fs_pkg.risk_flags.iter().any(|f| f == "unpinned_runner"));
    assert!(fs_pkg.facet_tags.iter().any(|f| f == "mcp_bridge"));

    let local_pkg = preview
        .iter()
        .find(|item| item.package_id == "local-bin")
        .expect("local-bin entry");
    assert!(!local_pkg.has_unpinned_runner());
    assert!(
        local_pkg
            .required_secrets
            .iter()
            .any(|s| s.env == "SERVICE_API_KEY" && s.kind == "secret")
    );

    // Verify `staged_manifests` decoding matches `@pkg-core`'s wire result envelope.
    let dto: PackageCommandResultDto = serde_json::from_value(json!({
        "request_id": "req-1",
        "action": "stage_mcp_json",
        "success": true,
        "message": "staged 1 package(s)",
        "staged_manifests": [{
            "schema_version": 2,
            "id": "remote-docs",
            "ownership": "installed",
            "revision": "rev-1",
            "materialized_fingerprint": "fp-1",
            "capability_bill": {
                "facet_tags": ["mcp_bridge", "fileserver"],
                "mount_paths": ["/mnt/remote-docs"],
                "command_paths": [],
                "manual_paths": [],
                "allow_network": true,
                "network_domains": ["docs.example.com"],
                "required_secrets": [],
                "risk_flags": ["unpinned_runner"]
            }
        }]
    }))
    .expect("decode PackageCommandResultDto");
    assert!(dto.success);
    assert_eq!(dto.action, "stage_mcp_json");
    assert_eq!(dto.staged_manifests.len(), 1);
    let parsed = parse_staged_preview_value(
        &serde_json::to_value(&dto.staged_manifests[0]).expect("to value"),
    )
    .expect("parse staged manifest");
    assert_eq!(parsed.package_id, "remote-docs");
    assert!(parsed.has_unpinned_runner());
    assert_eq!(parsed.mount_paths, vec!["/mnt/remote-docs".to_string()]);
}

#[test]
fn host_store_secret_plumbing_routes_strictly_via_stdin_never_argv() {
    let mut seen_args: Vec<String> = Vec::new();
    let mut seen_stdin = String::new();
    let secret = "ghp_secret_must_never_appear_in_argv_999";

    set_host_secret_with_runner("github_pat", secret, |args, stdin_payload| {
        seen_args = args.iter().map(|s| (*s).to_string()).collect();
        seen_stdin = stdin_payload.to_string();
        Ok(String::new())
    })
    .expect("secret write succeeds");

    assert_eq!(seen_args, vec!["q", "set-secret", "github_pat"]);
    assert!(
        seen_args.iter().all(|arg| !arg.contains(secret)),
        "secret value MUST NEVER appear in CLI argv"
    );
    assert_eq!(seen_stdin, secret);

    // Empty secret and invalid credential IDs are rejected fail-closed.
    assert!(set_host_secret_with_runner("github_pat", "   ", |_, _| Ok(String::new())).is_err());
    assert!(set_host_secret_with_runner("../escape", "tok", |_, _| Ok(String::new())).is_err());
}

#[test]
fn quartermaster_tile_namespace_jump_settings_cleanup_and_quick_open_work_together() {
    let (mut harness, (registry, store)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        let registry = install_agent_bridge(store);
        (view(), (registry, store))
    });

    harness.with_agent(move |_| {
        // 1. Settings no longer contains MCP/Skills/Memory; External Clients lives under System.
        assert_eq!(SettingsTab::from_wire("mcp"), None);
        assert_eq!(SettingsTab::from_wire("skills"), None);
        assert_eq!(SettingsTab::from_wire("memory"), None);
        assert_eq!(
            SettingsTab::from_wire("external_clients"),
            Some(SettingsTab::ExternalClients)
        );
        assert_eq!(
            SettingsTab::from_wire("integrations"),
            Some(SettingsTab::ExternalClients)
        );
        assert!(
            SettingsTab::agent_items()
                .iter()
                .any(|item| item.value == "external_clients" && item.label == "External Clients")
        );

        // 2. Quick Open discovers both Quartermaster and Memory by domain keywords.
        let qm_hits = crate::palette::filter(crate::palette::items(store), "mcp");
        assert!(
            qm_hits
                .iter()
                .any(|item| item.command == crate::palette::Command::Quartermaster)
        );
        let mem_hits = crate::palette::filter(crate::palette::items(store), "bm25");
        assert!(
            mem_hits
                .iter()
                .any(|item| item.command == crate::palette::Command::Memory)
        );

        // 3. Opening Quartermaster mounts Target::Quartermaster with `/mnt/package` focus view.
        let mock =
            crate::agent_bridge::tests::mock_live_instance("boot-qm", "/agent/1", "/agent/1");
        store.instances.set(vec![mock]);
        store.select_instance("boot-qm");
        store.open_quartermaster();
        assert!(store.quartermaster_open.get_untracked());
        assert_eq!(store.focus_view()["kind"], json!("quartermaster"));
        assert_eq!(store.focus_view()["path"], json!("/mnt/package"));

        // 4. Clicking `/mnt/github` opens adjacent Target::Namespace at `/mnt/github`
        //    while keeping Target::Quartermaster mounted on the scrolling desktop.
        store.jump_to_namespace_mount("/mnt/github");
        assert!(store.desktop.contains(&Target::Quartermaster));
        assert!(store.desktop.contains(&Target::Namespace("boot-qm".into())));
        assert_eq!(store.focus_view()["kind"], json!("namespace"));
        assert_eq!(store.focus_view()["path"], json!("/mnt/github"));

        // 5. Re-activating Quartermaster mounts the revealed `alan.quartermaster.*` scope.
        store.open_quartermaster();
    });
    harness.flush_tasks();
    harness.with_agent(move |_| {
        let snap = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(false),
            limit: Some(0),
            ..Default::default()
        });
        assert!(snap.iter().any(|c| {
            crate::agent_bridge::resolve_control_id(&registry, &c.r#ref).as_deref()
                == Some(ids::QUARTERMASTER_BINDING)
        }));

        // 6. Two-phase `confirmToken` enforcement on mutating `alan.quartermaster.*` controls:
        //    unconfirmed in-process act returns a `confirmToken`; replaying with token succeeds;
        //    external Channel A IPC denies even with a valid token.
        let confirm_policy = nsh_ui_sdk::fail_closed_confirm_policy();
        let valid_mcp = r#"{"mcpServers":{"demo":{"command":"/usr/bin/true"}}}"#;
        for (control_id, action, args) in [
            (ids::QUARTERMASTER_BINDING, "enable", vec![json!("github")]),
            (
                ids::QUARTERMASTER_INSTALL,
                "import_mcp_json",
                vec![json!(valid_mcp)],
            ),
            (ids::QUARTERMASTER_UNINSTALL, "press", vec![json!("github")]),
            (
                ids::QUARTERMASTER_SECRET,
                "set_secret",
                vec![json!("github_pat"), json!("secret-val")],
            ),
        ] {
            // Phase 1: without confirmToken -> challenge minted, action not executed.
            let step = json!({
                "ref": control_id,
                "action": action,
                "args": args
            });
            let challenge_resp = nsh_ui_sdk::dispatch_ipc_request(
                &registry,
                &IpcRequest::new("qm-challenge", "act", json!({ "steps": [step] })),
                Some(&confirm_policy),
            );
            assert!(challenge_resp.ok);
            let challenge = challenge_resp.result.expect("challenge result");
            assert_eq!(
                challenge["ok"],
                json!(false),
                "unconfirmed {control_id}::{action} must require confirmation"
            );
            let token = challenge["results"][0]["confirmToken"]
                .as_str()
                .unwrap_or_else(|| {
                    panic!("expected confirmToken for {control_id}::{action}: {challenge}")
                })
                .to_string();
            assert!(!token.is_empty());

            // External Channel A denies BOTH unconfirmed AND confirmed steps for mutating controls.
            let mut confirmed_step = step.clone();
            confirmed_step["confirmToken"] = json!(token);
            for ext_step in [step, confirmed_step.clone()] {
                let ext_resp = dispatch_external_ipc_request(
                    &registry,
                    &IpcRequest::new("ext-qm-deny", "act", json!({ "steps": [ext_step] })),
                );
                assert!(ext_resp.ok);
                let ext_res = ext_resp.result.expect("ipc result");
                assert_eq!(
                    ext_res["ok"],
                    json!(false),
                    "external IPC must deny mutating {control_id}::{action}"
                );
            }

            // Phase 2: in-process replay with valid `confirmToken` passes the confirmation gate.
            // (Skip `set_secret` execution here so tests never spawn `alan q set-secret` on disk;
            // its stdin runner is tested independently above.)
            if control_id != ids::QUARTERMASTER_SECRET {
                let confirmed_resp = nsh_ui_sdk::dispatch_ipc_request(
                    &registry,
                    &IpcRequest::new("qm-confirm", "act", json!({ "steps": [confirmed_step] })),
                    Some(&confirm_policy),
                );
                assert!(confirmed_resp.ok);
                let confirmed = confirmed_resp.result.expect("confirmed result");
                assert_eq!(
                    confirmed["ok"],
                    json!(true),
                    "confirmed {control_id}::{action} should pass gate: {confirmed}"
                );
            }
        }

        // QuartermasterState search filter narrows installed list cleanly.
        let st = QuartermasterState::default();
        assert!(st.filtered_packages().is_empty());
    });
}

#[tokio::test]
async fn preinstalled_package_reports_actual_binding_mode_and_allows_binding_updates() {
    let fs = Arc::new(MemFs::writable());
    create_tree(
        &fs,
        &[
            (0, 10, "mnt", FileKind::Dir),
            (10, 11, "package", FileKind::Dir),
            (11, 14, "result", FileKind::File),
            (11, 15, "installed", FileKind::Dir),
            (15, 40, "github-fileserver", FileKind::Dir),
            (40, 41, "manifest.json", FileKind::File),
            (40, 42, "binding.json", FileKind::File),
            (40, 43, "status", FileKind::File),
            (40, 44, "ctl", FileKind::File),
        ],
    )
    .await;
    let shell = Shell::new(InProcessTransport::new(fs));
    write_file_bytes(
        &shell,
        "/mnt/package/installed/github-fileserver/manifest.json",
        br#"{
            "schema_version": 2,
            "id": "github-fileserver",
            "ownership": "preinstalled",
            "version": "1.0.0",
            "description": "Built-in GitHub aP FileServer",
            "revision": "rev-builtin-1",
            "materialized_fingerprint": "sha256:builtin1",
            "facets": {
                "manuals": [],
                "commands": [],
                "services": [{
                    "id": "github",
                    "protocol": "ap",
                    "allow_network": true,
                    "network_domains": ["api.github.com"]
                }],
                "llm_drivers": []
            },
            "capability_bill": {
                "facet_tags": ["fileserver"],
                "mount_paths": ["/mnt/github"],
                "command_paths": [],
                "manual_paths": [],
                "allow_network": true,
                "network_domains": ["api.github.com"],
                "required_secrets": [],
                "risk_flags": []
            }
        }"#,
    )
    .await;
    write_file_bytes(
        &shell,
        "/mnt/package/installed/github-fileserver/binding.json",
        br#"{
            "package_id": "github-fileserver",
            "mode": "catalog",
            "access": "read_only",
            "allow_network": false,
            "host_grant_ids": [],
            "allowed_mounts": [],
            "updated_at": "2026-12-25T08:00:00Z"
        }"#,
    )
    .await;
    write_file_bytes(
        &shell,
        "/mnt/package/installed/github-fileserver/status",
        br#"{
            "package_id": "github-fileserver",
            "ownership": "preinstalled",
            "state": "installed",
            "revision": "rev-builtin-1",
            "reference_count": 0,
            "binding_mode": "catalog",
            "risk_flags": [],
            "secrets": []
        }"#,
    )
    .await;

    let packages = read_installed_packages(&shell)
        .await
        .expect("read preinstalled package");
    assert_eq!(packages.len(), 1);
    let builtin = &packages[0];
    assert!(builtin.is_preinstalled());
    assert_eq!(builtin.effective_binding_mode(), BindingMode::Catalog);

    // Preinstalled packages support explicit activation via `/mnt/package/installed/<pkg>/ctl`.
    let session = crate::client::Session {
        shell: shell.clone(),
        boot_id: "boot-builtin".into(),
        runtime_dir: std::path::PathBuf::new(),
    };
    let dirty = tokio::sync::Notify::new();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    super::ap_client::handle_intent(
        &session,
        super::types::QuartermasterIntent {
            key: "boot-builtin".into(),
            op: super::types::QuartermasterOp::SetBinding {
                package_id: "github-fileserver".into(),
                mode: BindingMode::Active,
                access: MountAccess::ReadOnly,
                allow_network: true,
                grants: Default::default(),
            },
        },
        &dirty,
        &tx,
    )
    .await;
    let update = rx.try_recv().expect("OpResult update");
    assert!(matches!(
        update,
        crate::worker::Update::Quartermaster(super::types::QuartermasterUpdate::OpResult {
            ok: true,
            ..
        })
    ));
    let written: serde_json::Value = serde_json::from_slice(
        &shell
            .cat("/mnt/package/installed/github-fileserver/ctl")
            .await
            .expect("read builtin ctl"),
    )
    .expect("builtin ctl json");
    assert_eq!(written["op"], "set_binding");
    assert_eq!(written["mode"], "active");
    assert_eq!(written["allow_network"], true);
}

#[test]
fn quartermaster_and_memory_mutations_stay_bound_to_displayed_host_and_fail_closed() {
    use crate::state::Link;
    use crate::worker::Intent;

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        (view(), store)
    });

    harness.with_agent(move |_| {
        let mut rx = store.record_intents();
        let host_a =
            crate::agent_bridge::tests::mock_live_instance("boot-host-a", "/agent/1", "/agent/1");
        let host_b =
            crate::agent_bridge::tests::mock_live_instance("boot-host-b", "/agent/2", "/agent/2");
        store.instances.set(vec![host_a, host_b]);
        store.select_instance("boot-host-a");

        // Open Quartermaster & Memory on Host A -> bound_boot = "boot-host-a".
        store.open_quartermaster();
        store.open_memory();
        while rx.try_recv().is_ok() {}

        // Switch focus to Host B (simulating returning to an already-open tile while Host B is focused).
        store.select_instance("boot-host-b");
        assert_eq!(store.focus.get_untracked().as_deref(), Some("boot-host-b"));

        // Every Quartermaster & Memory action must still target Host A (`bound_boot`), NEVER Host B.
        store.set_quartermaster_binding(
            "github".into(),
            BindingMode::Active,
            MountAccess::ReadOnly,
            false,
        );
        store.quartermaster.update(|qm| qm.mutating = false);
        store.uninstall_quartermaster_package("github".into());
        store.quartermaster.update(|qm| qm.mutating = false);
        store.approve_quartermaster_upgrade("github".into(), Some("stg-1".into()), None);
        store.quartermaster.update(|qm| qm.mutating = false);
        store.add_quartermaster_tap("acme".into(), "https://acme.example/tap.git".into(), None);
        store.quartermaster.update(|qm| qm.mutating = false);
        store.inspect_memory_ap("default".into(), "release.md".into());

        let mut seen = Vec::new();
        while let Ok(intent) = rx.try_recv() {
            match intent {
                Intent::Quartermaster(qm) => seen.push(("qm", qm.key)),
                Intent::Memory(mem) => seen.push(("mem", mem.key)),
                _ => {}
            }
        }
        assert_eq!(seen.len(), 5, "expected 5 bound intents, got {seen:?}");
        assert!(
            seen.iter().all(|(_, k)| k == "boot-host-a"),
            "all tile mutations/reads must target bound Host A, never focused Host B: {seen:?}"
        );

        // Disconnect Host A while Host B stays Live -> mutations MUST fail closed with zero intents.
        store.instances.update(|list| {
            if let Some(a) = list.iter_mut().find(|i| i.key() == "boot-host-a") {
                a.link = Link::Lost("disconnected".into());
            }
        });
        store.set_quartermaster_binding(
            "github".into(),
            BindingMode::Catalog,
            MountAccess::ReadOnly,
            false,
        );
        store.approve_quartermaster_upgrade("github".into(), None, None);
        store.inspect_memory_ap("default".into(), "release.md".into());
        assert!(
            rx.try_recv().is_err(),
            "disconnected bound_boot must fail closed without falling back to Host B"
        );
        assert!(
            store
                .toast
                .get_untracked()
                .is_some_and(|(msg, ok)| !ok && msg.contains("no longer connected")),
            "expected fail-closed disconnect toast"
        );

        // Explicit Refresh rebinds to live Host B; stale responses from Host A are ignored.
        store.refresh_quartermaster();
        assert_eq!(
            store
                .quartermaster
                .with_untracked(|qm| qm.bound_boot.clone()),
            Some("boot-host-b".into())
        );
        store.apply_quartermaster_update(super::types::QuartermasterUpdate::PackagesError {
            key: "boot-host-a".into(),
            request_seq: 1,
            message: "stale host A error".into(),
        });
        assert_eq!(
            store.quartermaster.with_untracked(|qm| qm.error.clone()),
            None,
            "stale update from prior Host A must be ignored after rebinding to Host B"
        );
    });
}

#[test]
fn agent_staged_review_resolves_pending_yield_while_operator_staged_uses_direct_ctl() {
    use super::phase2_types::QuartermasterPhase2Op;
    use super::types::QuartermasterOp;
    use crate::model::PendingRequest;
    use crate::worker::Intent;

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        (view(), store)
    });

    harness.with_agent(move |_| {
        let mut rx = store.record_intents();
        let mut host =
            crate::agent_bridge::tests::mock_live_instance("boot-agent", "/agent/1", "/agent/1");
        let yield_opts = r#"{"checkpoint_type":"package_stage_confirmation","capability":"package_stage","options":["approve","reject"],"default_option":"reject","details":{"capability":"package_stage","staged_id":"stg-agent-yield","package_id":"linear","tap":"alan-official","version":"1.1.0","tree_sha256":"sha-expected-1"}}"#;
        host.snap.requests.push(PendingRequest::from_files(
            "req-stage-99",
            "confirmation",
            "Stage linear",
            yield_opts,
        ));
        store.instances.set(vec![host]);
        store.select_instance("boot-agent");
        store.open_quartermaster();
        while rx.try_recv().is_ok() {}

        // 1. Agent-staged review with matching pending Yield: Approve answers Yield (`Intent::Respond`)
        //    and MUST NOT double-send direct `ApproveStaged`.
        store.approve_quartermaster_staged("stg-agent-yield".into(), Some("sha-expected-1".into()));
        let first = rx.try_recv().expect("approve yield intent");
        assert!(matches!(
            &first,
            Intent::Respond { key, request_id, bytes, .. }
                if key == "boot-agent"
                    && request_id == "req-stage-99"
                    && String::from_utf8_lossy(bytes).contains("approve")
        ));
        assert!(rx.try_recv().is_err(), "must not double-send ApproveStaged");

        // Reject on matching pending Yield also answers Yield (`reject`).
        store.reject_quartermaster_staged("stg-agent-yield".into());
        let rej = rx.try_recv().expect("reject yield intent");
        assert!(matches!(
            &rej,
            Intent::Respond { key, request_id, bytes, .. }
                if key == "boot-agent"
                    && request_id == "req-stage-99"
                    && String::from_utf8_lossy(bytes).contains("reject")
        ));
        assert!(rx.try_recv().is_err());

        // Digest mismatch on Agent-staged review fails closed with zero intents.
        store.approve_quartermaster_staged("stg-agent-yield".into(), Some("sha-tampered".into()));
        assert!(rx.try_recv().is_err());

        // 2. Operator-staged review (no matching pending Agent Yield) uses direct `ApproveStaged`/`RejectStaged`.
        store.approve_quartermaster_staged("stg-operator-1".into(), Some("sha-op-1".into()));
        assert!(matches!(
            rx.try_recv().expect("operator approve"),
            Intent::Quartermaster(qm)
                if qm.key == "boot-agent"
                    && matches!(qm.op, QuartermasterOp::Phase2(QuartermasterPhase2Op::ApproveStaged { .. }))
        ));
        store.quartermaster.update(|qm| qm.mutating = false);
        store.reject_quartermaster_staged("stg-operator-1".into());
        assert!(matches!(
            rx.try_recv().expect("operator reject"),
            Intent::Quartermaster(qm)
                if qm.key == "boot-agent"
                    && matches!(qm.op, QuartermasterOp::Phase2(QuartermasterPhase2Op::RejectStaged { .. }))
        ));
    });
}
