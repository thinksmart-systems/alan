//! Realistic 6-tree `aP` namespace fixtures modeled on Alan rollouts:
//! `/mnt/catalog`, `/mnt/branch`, `/mnt/package`, `/mnt/metrics`,
//! `/mnt/workstation`, and a 25-file `/mnt/project/src/*` Rust codebase.

use std::sync::Arc;

use alan_ap::InProcessTransport;
use alan_kernel::{Access, MountFs, Namespace};
use serde_json::json;

use super::codemode_tree_fs::TestTreeFs;

fn json_entry(path: &str, value: serde_json::Value) -> (String, Vec<u8>) {
    let encoded = serde_json::to_vec_pretty(&value).unwrap_or_default();
    (path.to_string(), encoded)
}

fn text_entry(path: &str, text: impl Into<String>) -> (String, Vec<u8>) {
    (path.to_string(), text.into().into_bytes())
}

/// Build the 6-tree `aP` namespace shared across all 10 A/B benchmark scenarios.
pub fn build_benchmark_namespace() -> InProcessTransport {
    let mut ns = Namespace::new();
    ns.mount(
        "/mnt",
        InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
        Access::ReadOnly,
    );
    for (mount_path, entries) in [
        ("/mnt/catalog", catalog_entries()),
        ("/mnt/branch", branch_entries()),
        ("/mnt/package", package_entries()),
        ("/mnt/metrics", metrics_entries()),
        ("/mnt/workstation", workstation_entries()),
        ("/mnt/project", project_entries()),
    ] {
        ns.mount(
            mount_path,
            InProcessTransport::new(Arc::new(TestTreeFs::read_only(entries))),
            Access::ReadOnly,
        );
    }
    InProcessTransport::new(Arc::new(MountFs::new(ns)))
}

fn catalog_entries() -> Vec<(String, Vec<u8>)> {
    vec![
        json_entry(
            "/summary.json",
            json!({
                "boot_id": "boot-2026-12-30-001",
                "fileservers_doc": "/mnt/catalog/fileservers.json",
                "packages_doc": "/mnt/catalog/packages.json",
                "repos_doc": "/mnt/catalog/repos.json",
                "services_doc": "/mnt/catalog/services.json",
                "workstreams_doc": "/mnt/catalog/workstreams.json"
            }),
        ),
        json_entry(
            "/repos.json",
            json!({
                "repos": [
                    { "name": "alan", "mount_path": "/mnt/workstation/repos/alan", "status_path": "/mnt/workstation/repos/alan/meta/status.json", "tier": "core" },
                    { "name": "cadio", "mount_path": "/mnt/workstation/repos/cadio", "status_path": "/mnt/workstation/repos/cadio/meta/status.json", "tier": "vertical" },
                    { "name": "m3", "mount_path": "/mnt/workstation/repos/m3", "status_path": "/mnt/workstation/repos/m3/meta/status.json", "tier": "vertical" },
                    { "name": "slowpage", "mount_path": "/mnt/workstation/repos/slowpage", "status_path": "/mnt/workstation/repos/slowpage/meta/status.json", "tier": "vertical" }
                ]
            }),
        ),
        json_entry(
            "/services.json",
            json!({
                "services": [
                    { "name": "agent-runtime", "status": "ready", "unit": "agent-runtime.unit", "latency_budget_ms": 250 },
                    { "name": "policy-engine", "status": "ready", "unit": "policy-engine.unit", "latency_budget_ms": 20 },
                    { "name": "ap-broker", "status": "ready", "unit": "ap-broker.unit", "latency_budget_ms": 50 },
                    { "name": "config-service", "status": "ready", "unit": "config-service.unit", "latency_budget_ms": 15 },
                    { "name": "sandbox-host", "status": "degraded", "unit": "sandbox-host.unit", "latency_budget_ms": 100 },
                    { "name": "telemetry-sink", "status": "ready", "unit": "telemetry-sink.unit", "latency_budget_ms": 40 }
                ]
            }),
        ),
        json_entry(
            "/fileservers.json",
            json!({
                "fileservers": [
                    { "id": "github-fileserver", "mount_path": "/mnt/github", "state": "stopped" },
                    { "id": "browser-fileserver", "mount_path": "/mnt/browser", "state": "degraded" },
                    { "id": "metrics-fileserver", "mount_path": "/mnt/metrics", "state": "running" }
                ]
            }),
        ),
        json_entry(
            "/packages.json",
            json!({
                "packages": [
                    { "id": "github-fileserver", "kind": "fileserver", "channel": "stable" },
                    { "id": "browser-fileserver", "kind": "fileserver", "channel": "stable" },
                    { "id": "metrics-fileserver", "kind": "fileserver", "channel": "stable" },
                    { "id": "mcp-linear", "kind": "mcp", "channel": "beta" },
                    { "id": "alan-self-iterate", "kind": "skill", "channel": "stable" },
                    { "id": "alan-release-prep", "kind": "skill", "channel": "stable" }
                ]
            }),
        ),
        json_entry(
            "/workstreams.json",
            json!({
                "workstreams": [
                    { "id": "ws-codemode", "owner": "morris", "priority": "P0", "state": "open" },
                    { "id": "ws-taint", "owner": "alice", "priority": "P0", "state": "open" },
                    { "id": "ws-release", "owner": "bob", "priority": "P1", "state": "open" },
                    { "id": "ws-storage", "owner": "carol", "priority": "P2", "state": "merged" },
                    { "id": "ws-deps", "owner": "dave", "priority": "P2", "state": "open" }
                ]
            }),
        ),
    ]
}

type BranchSpec = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    u64,
    u64,
    &'static [&'static str],
);

fn branch_entries() -> Vec<(String, Vec<u8>)> {
    let specs: &[BranchSpec] = &[
        (
            "main",
            "merged",
            "ws-storage",
            "/mnt/metrics/rollouts/r-001.json",
            42,
            10,
            &["/mnt/project/src/storage.rs", "/mnt/project/src/config.rs"],
        ),
        (
            "feat-codemode",
            "open",
            "ws-codemode",
            "/mnt/metrics/rollouts/r-002.json",
            612,
            48,
            &[
                "/mnt/project/src/broker.rs",
                "/mnt/project/src/worker.rs",
                "/mnt/project/src/sandbox.rs",
            ],
        ),
        (
            "fix-taint",
            "open",
            "ws-taint",
            "/mnt/metrics/rollouts/r-005.json",
            188,
            24,
            &[
                "/mnt/project/src/policy.rs",
                "/mnt/project/src/security.rs",
                "/mnt/project/src/engine.rs",
            ],
        ),
        (
            "chore-deps",
            "open",
            "ws-deps",
            "/mnt/metrics/rollouts/r-006.json",
            94,
            81,
            &["/mnt/project/src/http.rs", "/mnt/project/src/telemetry.rs"],
        ),
        (
            "exp-worker",
            "open",
            "ws-release",
            "/mnt/metrics/rollouts/r-008.json",
            310,
            15,
            &["/mnt/project/src/runtime.rs", "/mnt/project/src/queue.rs"],
        ),
    ];
    let mut entries = Vec::new();
    for &(name, status, ws, rollout_ref, ins, del, files) in specs {
        entries.push(json_entry(
            &format!("/{name}/meta.json"),
            json!({
                "branch": name,
                "status": status,
                "workstream_id": ws,
                "rollout_ref": rollout_ref,
                "base_sha": "a1b2c3d4e5f6",
                "commit_count": 4
            }),
        ));
        entries.push(json_entry(
            &format!("/{name}/diff.json"),
            json!({
                "branch": name,
                "insertions": ins,
                "deletions": del,
                "files": files
            }),
        ));
    }
    entries
}

type PackageSpec = (
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
    &'static [&'static str],
    &'static str,
    &'static [&'static str],
    &'static str,
);

fn package_entries() -> Vec<(String, Vec<u8>)> {
    let specs: &[PackageSpec] = &[
        (
            "github-fileserver",
            "0.4.1",
            "fileserver",
            Some("/mnt/github"),
            &["network", "ap_mount"],
            "stopped",
            &["GITHUB_TOKEN"],
            "9f1c2e3a4b5d6e7f8899aabbccddeeff",
        ),
        (
            "browser-fileserver",
            "0.3.2",
            "fileserver",
            Some("/mnt/browser"),
            &["ap_mount", "ui_automation"],
            "degraded",
            &["CHROME_CDP_TOKEN"],
            "7a2b3c4d5e6f708192a3b4c5d6e7f809",
        ),
        (
            "metrics-fileserver",
            "0.2.0",
            "fileserver",
            Some("/mnt/metrics"),
            &["ap_mount"],
            "ready",
            &[],
            "3c4d5e6f708192a3b4c5d6e7f8091a2b",
        ),
        (
            "mcp-linear",
            "1.1.0",
            "mcp",
            None,
            &["network", "mcp_tools"],
            "ready",
            &[],
            "5e6f708192a3b4c5d6e7f8091a2b3c4d",
        ),
        (
            "alan-self-iterate",
            "0.9.0",
            "skill",
            None,
            &["skill_docs"],
            "ready",
            &[],
            "1a2b3c4d5e6f708192a3b4c5d6e7f809",
        ),
        (
            "alan-release-prep",
            "0.9.0",
            "skill",
            None,
            &["skill_docs"],
            "ready",
            &[],
            "8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e",
        ),
    ];

    let mut lock_map = serde_json::Map::new();
    let mut entries = Vec::new();
    for &(id, ver, kind, mount_path, caps, state, missing, sha) in specs {
        lock_map.insert(
            id.to_string(),
            json!({ "version": ver, "tree_sha256": sha }),
        );
        entries.push(json_entry(
            &format!("/installed/{id}/manifest.json"),
            json!({
                "id": id,
                "version": ver,
                "kind": kind,
                "mount_path": mount_path,
                "declared_capabilities": caps,
                "description": format!("Alan Quartermaster package {id} ({kind}) v{ver}")
            }),
        ));
        entries.push(json_entry(
            &format!("/installed/{id}/status.json"),
            json!({
                "id": id,
                "state": state,
                "missing_secrets": missing,
                "last_checked": "2026-12-30T11:00:00Z"
            }),
        ));
    }
    entries.push(json_entry(
        "/lock.json",
        json!({ "version": 1, "packages": lock_map }),
    ));
    entries
}

type RolloutSpec = (
    &'static str,
    &'static str,
    u64,
    u64,
    u64,
    bool,
    &'static str,
    Option<&'static str>,
);

fn metrics_entries() -> Vec<(String, Vec<u8>)> {
    let specs: &[RolloutSpec] = &[
        ("r-001", "gpt-5.4", 3, 14_200, 620, true, "completed", None),
        ("r-002", "gpt-5.4", 4, 18_900, 840, true, "completed", None),
        (
            "r-003",
            "gemini-2.5-pro",
            6,
            31_400,
            1_420,
            false,
            "failed",
            Some("/mnt/workstation/incidents/INC-101.json"),
        ),
        (
            "r-004",
            "claude-sonnet-4",
            5,
            22_100,
            950,
            true,
            "completed",
            None,
        ),
        (
            "r-005",
            "gpt-5.4",
            7,
            41_500,
            2_110,
            false,
            "failed",
            Some("/mnt/workstation/incidents/INC-102.json"),
        ),
        (
            "r-006",
            "claude-sonnet-4",
            4,
            19_800,
            780,
            true,
            "completed",
            None,
        ),
        (
            "r-007",
            "gemini-2.5-pro",
            5,
            27_600,
            1_180,
            true,
            "completed",
            None,
        ),
        (
            "r-008",
            "gpt-5.4",
            8,
            46_300,
            2_340,
            false,
            "failed",
            Some("/mnt/workstation/incidents/INC-103.json"),
        ),
    ];

    let mut entries = vec![json_entry(
        "/summary.json",
        json!({
            "rollouts_dir": "/mnt/metrics/rollouts",
            "window_hours": 24,
            "total_rollouts": specs.len()
        }),
    )];
    for &(id, model, turns, tokens, latency_ms, passed, status, inc_ref) in specs {
        let events: Vec<serde_json::Value> = (1..=10)
            .map(|step| {
                json!({
                    "step": step,
                    "tool": if step % 2 == 0 { "read_file" } else { "list_dir" },
                    "elapsed_ms": latency_ms / 10 + step * 7,
                    "bytes_appended": 1280 + step * 110,
                    "note": format!("rollout {id} telemetry frame #{step} for model {model}")
                })
            })
            .collect();
        entries.push(json_entry(
            &format!("/rollouts/{id}.json"),
            json!({
                "id": id,
                "model": model,
                "turns": turns,
                "prompt_tokens": tokens,
                "latency_ms": latency_ms,
                "tests_passed": passed,
                "status": status,
                "incident_ref": inc_ref,
                "events": events
            }),
        ));
    }
    entries
}

fn workstation_entries() -> Vec<(String, Vec<u8>)> {
    let mut entries = vec![
        json_entry(
            "/status.json",
            json!({
                "host": "mac-studio-arm64",
                "release_branch": "feat-codemode",
                "active_project": "/mnt/project",
                "metrics_index": "/mnt/metrics/summary.json",
                "catalog_index": "/mnt/catalog/summary.json"
            }),
        ),
        text_entry(
            "/repos/alan/Cargo.toml",
            "[package]\nname = \"alan\"\nversion = \"0.1.15\"\nedition = \"2024\"\n\n[dependencies]\nnsh-core = \"0.9.0\"\ntokio = \"1.52\"\n",
        ),
        json_entry(
            "/repos/alan/meta/status.json",
            json!({ "repo": "alan", "health": "green", "open_prs": 3 }),
        ),
        text_entry(
            "/repos/cadio/Cargo.toml",
            "[package]\nname = \"cadio\"\nversion = \"0.3.0\"\nedition = \"2024\"\n\n[dependencies]\nnsh-core = \"0.9.0\"\nwgpu = \"24.0\"\n",
        ),
        json_entry(
            "/repos/cadio/meta/status.json",
            json!({ "repo": "cadio", "health": "green", "open_prs": 1 }),
        ),
        text_entry(
            "/repos/m3/Cargo.toml",
            "[package]\nname = \"m3\"\nversion = \"0.2.1\"\nedition = \"2024\"\n\n[dependencies]\nnsh-core = \"0.8.0\"\nrust_decimal = \"1.36\"\n",
        ),
        json_entry(
            "/repos/m3/meta/status.json",
            json!({ "repo": "m3", "health": "yellow", "open_prs": 2 }),
        ),
        text_entry(
            "/repos/slowpage/Cargo.toml",
            "[package]\nname = \"slowpage\"\nversion = \"0.4.0\"\nedition = \"2024\"\n\n[dependencies]\nnsh-core = \"0.10.0\"\n",
        ),
        json_entry(
            "/repos/slowpage/meta/status.json",
            json!({ "repo": "slowpage", "health": "green", "open_prs": 0 }),
        ),
        text_entry(
            "/notes/roadmap.md",
            "# Release Checklist\n\n- [x] Phase 1 QuickJS worker confinement\n- [x] Host aP broker read-only ops\n- [x] Dynamic taint propagation\n- [ ] Phase 2 write proposal staging\n",
        ),
    ];

    type IncidentSpec = (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        bool,
        &'static str,
        &'static str,
        &'static str,
    );
    let incidents: &[IncidentSpec] = &[
        (
            "INC-101",
            "SEC-101",
            "high",
            "open",
            false,
            "fix-taint",
            "verify_grant_scope",
            "ws-taint",
        ),
        (
            "INC-102",
            "SEC-102",
            "high",
            "mitigated",
            true,
            "feat-codemode",
            "enforce_worker_cap",
            "ws-codemode",
        ),
        (
            "INC-103",
            "SEC-103",
            "medium",
            "open",
            false,
            "exp-worker",
            "drain_queue_batch",
            "ws-release",
        ),
        (
            "INC-104",
            "SEC-104",
            "low",
            "mitigated",
            true,
            "chore-deps",
            "retry_http_backoff",
            "ws-deps",
        ),
    ];
    for &(id, ticket, severity, status, mitigated, branch, symbol, ws) in incidents {
        entries.push(json_entry(
            &format!("/incidents/{id}.json"),
            json!({
                "id": id,
                "ticket": ticket,
                "severity": severity,
                "status": status,
                "mitigated": mitigated,
                "branch": branch,
                "affected_symbol": symbol,
                "workstream_id": ws,
                "summary": format!("Incident {id} ({ticket}) tracking {symbol} on branch {branch}")
            }),
        ));
    }
    entries
}

/// Tuple descriptor for one generated Rust module under `/mnt/project/src/`.
type ModuleTuple = (
    &'static str,
    &'static str,
    &'static [&'static str],
    usize,
    usize,
    usize,
    Option<&'static str>,
    bool,
    Option<&'static str>,
);

const PROJECT_MODULES: &[ModuleTuple] = &[
    (
        "lib",
        "agent-runtime",
        &["config", "policy", "broker", "runtime"],
        2,
        0,
        6,
        None,
        false,
        None,
    ),
    (
        "main",
        "agent-runtime",
        &["cli", "config", "runtime"],
        1,
        1,
        8,
        None,
        false,
        None,
    ),
    ("config", "config-service", &[], 5, 0, 18, None, false, None),
    (
        "policy",
        "policy-engine",
        &["config"],
        6,
        1,
        22,
        Some("SEC-101"),
        false,
        Some("verify_grant_scope"),
    ),
    (
        "broker",
        "ap-broker",
        &["config", "policy", "fs"],
        7,
        4,
        28,
        None,
        false,
        None,
    ),
    (
        "worker",
        "ap-broker",
        &["config", "broker", "sandbox"],
        5,
        3,
        24,
        Some("SEC-102"),
        false,
        Some("enforce_worker_cap"),
    ),
    (
        "sandbox",
        "sandbox-host",
        &["config", "policy"],
        4,
        1,
        16,
        None,
        false,
        None,
    ),
    (
        "security",
        "policy-engine",
        &["config", "policy"],
        4,
        0,
        14,
        None,
        true,
        None,
    ),
    (
        "engine",
        "agent-runtime",
        &["config", "policy", "broker", "events"],
        6,
        4,
        26,
        None,
        false,
        None,
    ),
    (
        "runtime",
        "agent-runtime",
        &["config", "policy", "broker", "engine", "queue"],
        5,
        3,
        20,
        None,
        true,
        None,
    ),
    (
        "queue",
        "agent-runtime",
        &["config", "events"],
        4,
        2,
        12,
        Some("SEC-103"),
        false,
        Some("drain_queue_batch"),
    ),
    (
        "api",
        "agent-runtime",
        &["config", "policy", "broker", "auth"],
        4,
        2,
        12,
        None,
        false,
        None,
    ),
    (
        "auth",
        "policy-engine",
        &["config", "policy"],
        3,
        1,
        10,
        None,
        false,
        None,
    ),
    (
        "cache",
        "ap-broker",
        &["config", "storage"],
        3,
        1,
        10,
        None,
        false,
        None,
    ),
    (
        "cli",
        "agent-runtime",
        &["config", "policy"],
        3,
        1,
        12,
        None,
        false,
        None,
    ),
    (
        "db",
        "ap-broker",
        &["config", "storage"],
        3,
        2,
        10,
        None,
        false,
        None,
    ),
    (
        "events",
        "telemetry-sink",
        &["config"],
        4,
        1,
        10,
        None,
        false,
        None,
    ),
    (
        "fs",
        "ap-broker",
        &["config", "policy"],
        5,
        3,
        14,
        None,
        false,
        None,
    ),
    (
        "http",
        "telemetry-sink",
        &["config", "policy", "broker"],
        3,
        2,
        10,
        Some("SEC-104"),
        false,
        Some("retry_http_backoff"),
    ),
    (
        "metrics",
        "telemetry-sink",
        &["config", "events"],
        3,
        0,
        10,
        None,
        false,
        None,
    ),
    (
        "router",
        "ap-broker",
        &["config", "policy", "broker"],
        4,
        2,
        12,
        None,
        false,
        None,
    ),
    (
        "scheduler",
        "agent-runtime",
        &["config", "queue", "broker"],
        3,
        2,
        10,
        None,
        false,
        None,
    ),
    (
        "storage",
        "ap-broker",
        &["config"],
        4,
        2,
        12,
        None,
        false,
        None,
    ),
    (
        "telemetry",
        "telemetry-sink",
        &["config", "metrics"],
        3,
        1,
        10,
        None,
        false,
        None,
    ),
    (
        "workflow",
        "agent-runtime",
        &["config", "policy", "broker", "scheduler"],
        4,
        2,
        14,
        None,
        false,
        None,
    ),
];

fn project_entries() -> Vec<(String, Vec<u8>)> {
    assert_eq!(PROJECT_MODULES.len(), 25);
    let mut entries = vec![text_entry(
        "/Cargo.toml",
        "[package]\nname = \"alan-bench-project\"\nversion = \"0.9.4\"\nedition = \"2024\"\n\n[dependencies]\nanyhow = \"1.0\"\nserde = \"1.0\"\ntokio = \"1.52\"\n",
    )];
    for &(name, service, imports, pub_fns, async_fns, extra_lines, sec_todo, blocker, marker) in
        PROJECT_MODULES
    {
        let mut src = String::new();
        src.push_str(&format!("//! Module `{name}` for benchmark suite.\n"));
        src.push_str(&format!("// @service: {service}\n\n"));
        for dep in imports {
            src.push_str(&format!("use crate::{dep};\n"));
        }
        src.push_str(&format!(
            "\npub struct {}State {{\n    pub active: bool,\n    pub revisions: u64,\n}}\n\n",
            capitalize(name)
        ));
        if let Some(ticket) = sec_todo {
            src.push_str(&format!(
                "// TODO(security): {ticket} tighten boundary check in {name}\n"
            ));
        }
        if blocker {
            src.push_str(&format!(
                "// TODO(blocker): resolve invariant before merge in {name}\n"
            ));
        }
        for idx in 0..pub_fns {
            let fn_name = if idx == 0 {
                marker
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{name}_entry_{idx}"))
            } else {
                format!("{name}_op_{idx}")
            };
            let kw = if idx < async_fns {
                "pub async fn"
            } else {
                "pub fn"
            };
            src.push_str(&format!(
                "{kw} {fn_name}(input: &str) -> usize {{\n    let normalized = input.trim();\n    normalized.len() + {idx}\n}}\n\n"
            ));
        }
        for pad in 0..extra_lines {
            src.push_str(&format!(
                "// invariant-note-{pad}: deterministic padding line for {name} realistic sizing\n"
            ));
        }
        entries.push(text_entry(&format!("/src/{name}.rs"), src));
    }
    entries
}

fn capitalize(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}
