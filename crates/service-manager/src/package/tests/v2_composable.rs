//! Behavior-driven tests for ADR-0074 schema_version = 2 composable packages,
//! edge importers (`SKILL.md`, `commands/*.md`, v1 manifests, `mcp.json`),
//! all 5 `ProtocolDriver` presets, first-party package manifests, and
//! floating external runner (`unpinned_runner`) risk flagging.

use std::path::PathBuf;

use alan_agent_engine::LlmProvider;

use super::*;
use crate::connection::provider_packages::resolve_provider_selection;

fn composable_v2_snapshot(version: &str, include_runner_risk: bool) -> PackageSnapshot {
    let command_script = if include_runner_risk {
        "#!/bin/sh\nnpx -y @demo/runner \"$@\"\n"
    } else {
        "#!/bin/sh\nprintf '{\"ok\":true}\\n'\n"
    };
    PackageSnapshot {
        source_name: "omni-suite".to_string(),
        entries: vec![
            PackageSnapshotEntry {
                path: "alan-package.toml".to_string(),
                bytes: format!(
                    r#"schema_version = 2
version = "{version}"
description = "All-in-one composable Quartermaster suite"

[manuals]
paths = ["docs/GUIDE.md"]

[[manuals.entries]]
id = "quick-ref"
path = "docs/quick-ref.md"
synopsis = "Quick operator reference for omni-suite"

[[commands]]
name = "omni_check"
description = "Check omni workspace health"
entrypoint = "bin/omni-check.sh"
capability = "network"
allow_network = true
network_domains = ["api.omni.example"]

[[commands.required_secrets]]
credential_id = "omni_api_token"
env = "OMNI_API_TOKEN"

[[services]]
id = "omni-ap"
protocol = "ap"
description = "Native aP FileServer for omni state"
entrypoint = "bin/omni-ap.sh"
allow_network = true
network_domains = ["api.omni.example"]
timeout_secs = 20

[services.transport]
type = "stdio"
command = "bin/omni-ap.sh"

[[services.required_secrets]]
credential_id = "omni_api_token"
env = "OMNI_API_TOKEN"

[[services]]
id = "omni-mcp"
protocol = "mcp"
description = "MCP bridge for omni tools"
capability = "read"
timeout_secs = 15

[services.transport]
type = "stdio"
command = "bin/omni-mcp.sh"

[[llm_drivers]]
id = "omni_eval"
protocol = "decisions_native"
display_name = "Omni Native Evaluator"
default_base_url = "https://eval.omni.example/v1"
default_model = "omni-eval-1"
models = ["omni-eval-1"]
auth_mode = "bearer_api_key"
"#
                )
                .into_bytes(),
                executable: false,
            },
            PackageSnapshotEntry {
                path: "docs/GUIDE.md".to_string(),
                bytes: b"---\nname: guide\ndescription: Operator guide for omni-suite.\n---\n\n# Guide\nUse /mnt/omni-ap and /mnt/mcp/omni-mcp.\n".to_vec(),
                executable: false,
            },
            PackageSnapshotEntry {
                path: "docs/quick-ref.md".to_string(),
                bytes: b"# Quick Ref\nCheck status via `/bin/omni_check`.\n".to_vec(),
                executable: false,
            },
            PackageSnapshotEntry {
                path: "bin/omni-check.sh".to_string(),
                bytes: command_script.as_bytes().to_vec(),
                executable: true,
            },
            PackageSnapshotEntry {
                path: "bin/omni-ap.sh".to_string(),
                bytes: b"#!/bin/sh\nexit 0\n".to_vec(),
                executable: true,
            },
            PackageSnapshotEntry {
                path: "bin/omni-mcp.sh".to_string(),
                bytes: b"#!/bin/sh\nexit 0\n".to_vec(),
                executable: true,
            },
        ],
    }
}

#[test]
fn composable_v2_package_installs_verifies_upgrades_and_uninstalls_atomically() {
    let service = PackageService::ephemeral().unwrap();

    let installed = service
        .execute(PackageCommand::Install {
            request_id: "v2-install".to_string(),
            package_id: "omni-suite".to_string(),
            snapshot: composable_v2_snapshot("1.0.0", false),
        })
        .unwrap();
    assert!(installed.success, "{}", installed.message);
    let record = installed.package.unwrap();
    assert_eq!(record.manifest_version.as_deref(), Some("1.0.0"));
    assert_eq!(record.facets.manuals.len(), 2);
    assert_eq!(record.facets.commands.len(), 1);
    assert_eq!(record.facets.services.len(), 2);
    assert_eq!(record.facets.ap_services().count(), 1);
    assert_eq!(record.facets.mcp_services().count(), 1);
    assert_eq!(record.facets.llm_drivers.len(), 1);
    assert_eq!(
        record.facets.facet_tags(),
        vec![
            "manuals",
            "commands",
            "fileserver",
            "mcp_bridge",
            "llm_driver"
        ]
    );
    assert!(record.risk_flags.is_empty());

    let bill = record.facets.capability_bill(&record.risk_flags);
    assert_eq!(bill.mount_paths, vec!["/mnt/omni-ap", "/mnt/mcp/omni-mcp"]);
    assert_eq!(bill.command_paths, vec!["/bin/omni_check"]);
    assert_eq!(
        bill.manual_paths,
        vec!["guide/SKILL.md", "quick-ref/SKILL.md"]
    );
    assert!(bill.allow_network);
    assert_eq!(bill.network_domains, vec!["api.omni.example"]);
    assert_eq!(bill.required_secrets.len(), 1);
    assert_eq!(bill.required_secrets[0].credential_id, "omni_api_token");
    assert_eq!(bill.required_secrets[0].env, "OMNI_API_TOKEN");

    // Verify succeeds cleanly on materialized composable content.
    let verified = service
        .execute(PackageCommand::Verify {
            request_id: "v2-verify".to_string(),
        })
        .unwrap();
    assert!(verified.success, "{}", verified.message);

    // Upgrade atomically to 2.0.0 with a floating runner introduced.
    let upgraded = service
        .execute(PackageCommand::Upgrade {
            request_id: "v2-upgrade".to_string(),
            package_id: "omni-suite".to_string(),
            snapshot: composable_v2_snapshot("2.0.0", true),
        })
        .unwrap();
    assert!(upgraded.success, "{}", upgraded.message);
    let upgraded_record = upgraded.package.unwrap();
    assert_eq!(upgraded_record.manifest_version.as_deref(), Some("2.0.0"));
    assert_eq!(
        upgraded_record.risk_flags,
        vec![PackageRiskFlag::UnpinnedRunner]
    );
    assert_ne!(upgraded_record.revision, record.revision);

    // Uninstall atomically clears catalog.
    let removed = service
        .execute(PackageCommand::Uninstall {
            request_id: "v2-uninstall".to_string(),
            package_id: "omni-suite".to_string(),
        })
        .unwrap();
    assert!(removed.success, "{}", removed.message);
    assert!(service.catalog().unwrap().packages.is_empty());
}

#[test]
fn all_first_party_packages_validate_and_install_as_schema_v2() {
    let packages_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("packages");
    let expected = [
        ("alan-arena", true, false, false, false, false),
        ("alan-release-prep", true, false, false, false, false),
        ("alan-self-iterate", true, false, false, false, false),
        ("anthropic-provider", false, false, false, false, true),
        ("browser-fileserver", true, false, true, false, false),
        ("colab-compute", true, true, false, false, false),
        ("desktop-fileserver", true, false, true, false, false),
        ("gdrive-fileserver", true, false, true, false, false),
        ("gemini-api", true, true, false, false, false),
        ("github-fileserver", true, false, true, false, false),
        ("personal-notes-mcp", false, false, false, true, false),
    ];

    let service = PackageService::ephemeral().unwrap();
    for (pkg, has_manuals, has_commands, has_ap, has_mcp, has_llm) in expected {
        let dir = packages_dir.join(pkg);
        let raw_manifest = fs::read_to_string(dir.join("alan-package.toml")).unwrap();
        assert!(
            raw_manifest.contains("schema_version = 2"),
            "{pkg}/alan-package.toml must be migrated to schema_version = 2"
        );
        let snapshot = PackageSnapshot::from_directory(&dir).unwrap();
        let res = service
            .execute(PackageCommand::Install {
                request_id: format!("fp-install-{pkg}"),
                package_id: pkg.to_string(),
                snapshot,
            })
            .unwrap();
        assert!(res.success, "first-party `{pkg}` failed: {}", res.message);
        let record = res.package.unwrap();
        assert_eq!(record.facets.has_manuals(), has_manuals, "{pkg} manuals");
        assert_eq!(record.facets.has_commands(), has_commands, "{pkg} commands");
        assert_eq!(record.facets.has_ap_services(), has_ap, "{pkg} ap services");
        assert_eq!(
            record.facets.has_mcp_services(),
            has_mcp,
            "{pkg} mcp services"
        );
        assert_eq!(
            record.facets.has_llm_drivers(),
            has_llm,
            "{pkg} llm_drivers"
        );
        assert!(
            record.risk_flags.is_empty(),
            "first-party `{pkg}` must not carry unpinned_runner risk: {:?}",
            record.risk_flags
        );
    }
}

#[test]
fn llm_drivers_validate_all_five_protocol_drivers_and_reject_unknown_protocols() {
    let service = PackageService::ephemeral().unwrap();
    let drivers = [
        ("drv-resp", "openai_responses", LlmProvider::OpenAiResponses),
        (
            "drv-chat",
            "openai_chat",
            LlmProvider::OpenAiChatCompletionsCompatible,
        ),
        (
            "drv-anth",
            "anthropic_messages",
            LlmProvider::AnthropicMessages,
        ),
        (
            "drv-gem",
            "gemini_generate_content",
            LlmProvider::GoogleGeminiGenerateContent,
        ),
        (
            "drv-dec",
            "decisions_native",
            LlmProvider::TypesafeEvaluation,
        ),
    ];

    for (pkg_id, protocol, expected_provider) in drivers {
        let snapshot = PackageSnapshot {
            source_name: pkg_id.to_string(),
            entries: vec![PackageSnapshotEntry {
                path: "alan-package.toml".to_string(),
                bytes: format!(
                    r#"schema_version = 2

[[llm_drivers]]
id = "{pkg_id}"
protocol = "{protocol}"
display_name = "Driver {protocol}"
default_base_url = "https://api.example.com/v1"
auth_mode = "bearer_api_key"
"#
                )
                .into_bytes(),
                executable: false,
            }],
        };
        let res = service
            .execute(PackageCommand::Install {
                request_id: format!("install-{pkg_id}"),
                package_id: pkg_id.to_string(),
                snapshot,
            })
            .unwrap();
        assert!(res.success, "{protocol} failed: {}", res.message);

        let (resolved_provider, resolved_pkg) =
            resolve_provider_selection(&format!("pkg:{pkg_id}"), Some(&service)).unwrap();
        assert_eq!(resolved_provider, expected_provider);
        assert_eq!(resolved_pkg.unwrap().1.protocol, protocol);
    }

    // Unknown protocol in v2 fails closed and directs custom backends to `ap` services.
    let unknown_snapshot = PackageSnapshot {
        source_name: "bad-drv".to_string(),
        entries: vec![PackageSnapshotEntry {
            path: "alan-package.toml".to_string(),
            bytes: br#"schema_version = 2

[[llm_drivers]]
id = "custom_rpc"
protocol = "my_custom_rpc"
display_name = "Custom RPC"
default_base_url = "https://rpc.example.com"
auth_mode = "none"
"#
            .to_vec(),
            executable: false,
        }],
    };
    let rejected = service
        .execute(PackageCommand::Install {
            request_id: "install-bad-drv".to_string(),
            package_id: "bad-drv".to_string(),
            snapshot: unknown_snapshot,
        })
        .unwrap();
    assert!(!rejected.success);
    assert!(
        rejected.message.contains("[[services]]") && rejected.message.contains("`ap`"),
        "expected diagnostic directing custom backends to ap services, got: {}",
        rejected.message
    );

    // v2 strictly rejects the legacy v1 alias `openai_chat_completions_compatible`, while v1 accepts it.
    let v2_legacy_alias = PackageSnapshot {
        source_name: "v2-alias".to_string(),
        entries: vec![PackageSnapshotEntry {
            path: "alan-package.toml".to_string(),
            bytes: br#"schema_version = 2

[[llm_drivers]]
id = "alias_drv"
protocol = "openai_chat_completions_compatible"
display_name = "Alias"
default_base_url = "https://api.example.com/v1"
auth_mode = "none"
"#
            .to_vec(),
            executable: false,
        }],
    };
    let v2_rejected = service
        .execute(PackageCommand::Install {
            request_id: "v2-alias-fail".to_string(),
            package_id: "v2-alias".to_string(),
            snapshot: v2_legacy_alias,
        })
        .unwrap();
    assert!(!v2_rejected.success);

    let v1_legacy_alias = PackageSnapshot {
        source_name: "v1-alias".to_string(),
        entries: vec![PackageSnapshotEntry {
            path: "alan-package.toml".to_string(),
            bytes: br#"schema_version = 1
kind = "provider"

[provider]
provider_id = "v1_compat"
protocol = "openai_chat_completions_compatible"
display_name = "V1 Compat"
default_base_url = "https://api.example.com/v1"
auth_mode = "none"
"#
            .to_vec(),
            executable: false,
        }],
    };
    let v1_ok = service
        .execute(PackageCommand::Install {
            request_id: "v1-alias-ok".to_string(),
            package_id: "v1-alias".to_string(),
            snapshot: v1_legacy_alias,
        })
        .unwrap();
    assert!(v1_ok.success, "{}", v1_ok.message);
    assert_eq!(
        v1_ok.package.unwrap().facets.llm_drivers[0].protocol,
        "openai_chat"
    );
}

#[test]
fn edge_importers_normalize_bare_skill_commands_and_mcp_json_with_unpinned_runner_detection() {
    let service = PackageService::ephemeral().unwrap();

    // 1. Bare root SKILL.md -> normalized manuals facet with `<id>/SKILL.md`.
    let bare_skill = PackageSnapshot {
        source_name: "rust-triage".to_string(),
        entries: vec![PackageSnapshotEntry {
            path: "SKILL.md".to_string(),
            bytes: b"---\nname: rust-triage\ndescription: Triage Rust failures calmly.\n---\n\nSteps here.\n".to_vec(),
            executable: false,
        }],
    };
    let bare_res = service
        .execute(PackageCommand::Install {
            request_id: "edge-bare-skill".to_string(),
            package_id: "rust-triage".to_string(),
            snapshot: bare_skill,
        })
        .unwrap();
    assert!(bare_res.success, "{}", bare_res.message);
    let bare_rec = bare_res.package.unwrap();
    assert_eq!(bare_rec.facets.manuals.len(), 1);
    assert_eq!(
        bare_rec
            .facets
            .capability_bill(&bare_rec.risk_flags)
            .manual_paths,
        vec!["rust-triage/SKILL.md"]
    );
    assert!(!bare_rec.facets.has_commands() && !bare_rec.facets.has_services());

    // 2. Bare commands/*.md tree -> normalized manuals facet.
    let commands_tree = PackageSnapshot {
        source_name: "slash-kit".to_string(),
        entries: vec![PackageSnapshotEntry {
            path: "commands/ship-it.md".to_string(),
            bytes: b"# Ship It\nRun checks before release.\n".to_vec(),
            executable: false,
        }],
    };
    let cmd_res = service
        .execute(PackageCommand::Install {
            request_id: "edge-commands-md".to_string(),
            package_id: "slash-kit".to_string(),
            snapshot: commands_tree,
        })
        .unwrap();
    assert!(cmd_res.success, "{}", cmd_res.message);
    assert_eq!(
        cmd_res.package.unwrap().facets.manuals[0].skill_id,
        "ship-it"
    );

    // 3. StageMcpJson previews capability bills + unpinned_runner without mutating catalog.
    let mcp_json = r#"{
        "mcpServers": {
            "Linear": {
                "command": "npx",
                "args": ["-y", "@linear/mcp-server"]
            },
            "Python Helper": {
                "command": "uvx",
                "args": ["mcp-server-fetch"]
            },
            "Local Fixed": {
                "command": "/usr/local/bin/pinned-mcp",
                "args": ["--stdio"]
            }
        }
    }"#;
    let staged = service
        .execute(PackageCommand::StageMcpJson {
            request_id: "stage-mcp-1".to_string(),
            raw_json: mcp_json.to_string(),
            allow_network: false,
            package_id: None,
            pin_versions: BTreeMap::new(),
        })
        .unwrap();
    assert!(staged.success, "{}", staged.message);
    assert_eq!(staged.staged_manifests.len(), 3);
    assert!(
        !service.catalog().unwrap().packages.contains_key("linear"),
        "stage_mcp_json must not mutate installed catalog"
    );
    let linear_manifest = staged
        .staged_manifests
        .iter()
        .find(|doc| doc.id == "linear")
        .unwrap();
    assert_eq!(
        linear_manifest.capability_bill.risk_flags,
        vec![PackageRiskFlag::UnpinnedRunner]
    );
    let python_manifest = staged
        .staged_manifests
        .iter()
        .find(|doc| doc.id == "python-helper")
        .unwrap();
    assert_eq!(
        python_manifest.capability_bill.risk_flags,
        vec![PackageRiskFlag::UnpinnedRunner]
    );
    let local_manifest = staged
        .staged_manifests
        .iter()
        .find(|doc| doc.id == "local-fixed")
        .unwrap();
    assert!(local_manifest.capability_bill.risk_flags.is_empty());

    // 4. ImportMcpJson installs all servers in zero-authority Catalog mode with source_kind = "mcp_json".
    let imported = service
        .execute(PackageCommand::ImportMcpJson {
            request_id: "import-mcp-1".to_string(),
            raw_json: mcp_json.to_string(),
            allow_network: false,
            package_id: None,
            pin_versions: BTreeMap::new(),
        })
        .unwrap();
    assert!(imported.success, "{}", imported.message);
    assert_eq!(imported.packages.len(), 3);
    for pkg_id in ["linear", "python-helper", "local-fixed"] {
        let rec = service.resolve(pkg_id).unwrap();
        assert_eq!(rec.source_kind, "mcp_json");
        assert_eq!(rec.facets.mcp_services().count(), 1);
        assert!(
            service.root_binding(pkg_id).unwrap().is_none(),
            "import_mcp_json must leave `{pkg_id}` in zero-authority Catalog mode"
        );
    }
    assert!(
        service
            .resolve("linear")
            .unwrap()
            .has_risk(PackageRiskFlag::UnpinnedRunner)
    );
    assert!(
        service
            .resolve("python-helper")
            .unwrap()
            .has_risk(PackageRiskFlag::UnpinnedRunner)
    );
    assert!(
        !service
            .resolve("local-fixed")
            .unwrap()
            .has_risk(PackageRiskFlag::UnpinnedRunner)
    );
}
