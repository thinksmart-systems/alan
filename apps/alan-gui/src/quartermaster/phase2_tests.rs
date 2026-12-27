//! Behavior-driven tests for Phase 2 Quartermaster signed remote distribution:
//! signed Taps + TOFU root-key fingerprint verification, Discover search, `q.lock`,
//! Capability Bill + `unpinned_runner`, held upgrade Permission & `/man` Diff review,
//! Agent-staged Yield confirmation, and two-phase `confirmToken` Channel A controls.

use std::sync::Arc;

use alan_ap::{Fid, FileKind, FileServer, InProcessTransport, reference::MemFs};
use alan_shell::Shell;
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::IpcRequest;
use serde_json::json;

use crate::agent_bridge::{dispatch_external_ipc_request, ids, install_agent_bridge};
use crate::desktop::Target;
use crate::model::PendingRequest;
use crate::state::{Attention, Store};
use crate::worker::Update;

use super::ap_client::{handle_intent, read_installed_packages, write_global_ctl};
use super::phase2_types::{
    CapabilityDiffDto, ManualFileDiffDto, QuartermasterPhase2Op, QuartermasterPhase2State,
    QuartermasterPhase2Update, QuartermasterSection, RunnerPinningNoteDto, StagedPackageReviewDto,
    TapMetaDoc,
};
use super::remote_client::{read_lock_doc, read_staged_reviews, read_taps};
use super::types::{
    CapabilityBillDto, PackageManifestDoc, QuartermasterIntent, QuartermasterOp,
    QuartermasterUpdate,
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

async fn write_bytes(shell: &Shell, path: &str, bytes: &[u8]) {
    shell
        .write(path, bytes)
        .await
        .unwrap_or_else(|err| panic!("write fixture file {path}: {err:?}"));
}

async fn make_phase2_shell() -> Shell {
    let fs = Arc::new(MemFs::writable());
    create_tree(
        &fs,
        &[
            (0, 10, "mnt", FileKind::Dir),
            (10, 11, "package", FileKind::Dir),
            (11, 12, "ctl", FileKind::File),
            (11, 13, "events", FileKind::File),
            (11, 14, "result", FileKind::File),
            (11, 15, "lock", FileKind::File),
            (11, 16, "taps", FileKind::Dir),
            (11, 17, "staged", FileKind::Dir),
            (11, 18, "installed", FileKind::Dir),
            // Official trusted tap
            (16, 20, "alan-official", FileKind::Dir),
            (20, 21, "meta.json", FileKind::File),
            (20, 22, "index.json", FileKind::File),
            (20, 23, "status", FileKind::File),
            // Third-party tap awaiting TOFU confirmation
            (16, 30, "community", FileKind::Dir),
            (30, 31, "meta.json", FileKind::File),
            (30, 32, "index.json", FileKind::File),
            (30, 33, "status", FileKind::File),
            // Agent-staged remote install review
            (17, 40, "stg-agent-1", FileKind::Dir),
            (40, 41, "review.json", FileKind::File),
            // Installed package with a held capability-expanding upgrade
            (18, 50, "github", FileKind::Dir),
            (50, 51, "manifest.json", FileKind::File),
            (50, 52, "provenance.json", FileKind::File),
            (50, 53, "binding.json", FileKind::File),
            (50, 54, "status", FileKind::File),
            (50, 55, "pending_upgrade.json", FileKind::File),
            (50, 56, "ctl", FileKind::File),
        ],
    )
    .await;

    let shell = Shell::new(InProcessTransport::new(fs));

    write_bytes(
        &shell,
        "/mnt/package/taps/alan-official/meta.json",
        br#"{"alias":"alan-official","url":"https://github.com/thinksmart-systems/alan-tap.git","official":true,"trusted":true,"pending_tofu":false,"root_fingerprint":"sha256:1111111111111111111111111111111111111111111111111111111111111111","root_key_ids":["root-key-1"],"root_version":2,"timestamp_version":10,"snapshot_version":9,"targets_version":8,"expires_at":"2027-01-15T00:00:00Z","last_synced_at":"2026-12-25T18:00:00Z"}"#,
    )
    .await;
    write_bytes(
        &shell,
        "/mnt/package/taps/alan-official/index.json",
        br#"{"schema_version":1,"tap":"alan-official","targets_version":8,"updated_at":"2026-12-25T18:00:00Z","packages":[{"id":"github","package_ref":"github","version":"2.0.0","description":"Official GitHub FileServer and manuals","commit":"abcdef1234567890","artifact_url":"https://releases.thinksmart.systems/github-2.0.0.tar.zst","tree_sha256":"deadbeef00000000000000000000000000000000000000000000000000002000","facets":["fileserver","manuals"],"network_domains":["api.github.com"],"attestation":{"digest":"sha256:att1","url":"https://releases.thinksmart.systems/github-2.0.0.intoto.jsonl","predicate_type":"https://slsa.dev/provenance/v1"}},{"id":"linear","package_ref":"linear","version":"1.1.0","description":"Linear issue tracker bridge","commit":"1234567890abcdef","artifact_url":"https://releases.thinksmart.systems/linear-1.1.0.tar.zst","tree_sha256":"cafebabe00000000000000000000000000000000000000000000000000001100","facets":["mcp_bridge","manuals"],"network_domains":["api.linear.app"]}]}"#,
    )
    .await;
    write_bytes(
        &shell,
        "/mnt/package/taps/alan-official/status",
        br#"{"alias":"alan-official","official":true,"trusted":true,"synced":true,"pending_tofu":false,"root_fingerprint":"sha256:1111111111111111111111111111111111111111111111111111111111111111","package_count":2,"last_synced_at":"2026-12-25T18:00:00Z"}"#,
    )
    .await;

    // Untrusted community tap awaiting TOFU approval
    write_bytes(
        &shell,
        "/mnt/package/taps/community/meta.json",
        br#"{"alias":"community","url":"https://example.org/community-tap.git","official":false,"trusted":false,"pending_tofu":true,"root_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","root_key_ids":["comm-root-1"],"root_version":1,"timestamp_version":1,"snapshot_version":1,"targets_version":1}"#,
    )
    .await;
    write_bytes(
        &shell,
        "/mnt/package/taps/community/index.json",
        br#"{"schema_version":1,"tap":"community","targets_version":1,"packages":[{"id":"postgres-mcp","package_ref":"community/postgres-mcp","version":"0.3.0","description":"Community PostgreSQL MCP bridge","commit":"99999999","artifact_url":"https://example.org/pg-0.3.0.tar.zst","tree_sha256":"1234000000000000000000000000000000000000000000000000000000000300","facets":["mcp_bridge"],"network_domains":[]}]}"#,
    )
    .await;
    write_bytes(
        &shell,
        "/mnt/package/taps/community/status",
        br#"{"alias":"community","official":false,"trusted":false,"synced":false,"pending_tofu":true,"root_fingerprint":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","package_count":0}"#,
    )
    .await;

    write_bytes(
        &shell,
        "/mnt/package/lock",
        br#"{
            "schema_version": 1,
            "generated_at": "2026-12-25T18:05:00Z",
            "packages": [{
                "id": "github",
                "package_ref": "github",
                "ownership": "installed",
                "tap": "alan-official",
                "version": "1.2.0",
                "source_url": "https://releases.thinksmart.systems/github-1.2.0.tar.zst",
                "commit": "1111aaaa",
                "revision": "rev-gh-1",
                "tree_sha256": "aaa1110000000000000000000000000000000000000000000000000000001200",
                "signer_key_id": "targets-key-1",
                "attestation": "sha256:att-old",
                "locked_at": "2026-12-25T17:00:00Z"
            }]
        }"#,
    )
    .await;

    write_bytes(
        &shell,
        "/mnt/package/staged/stg-agent-1/review.json",
        br#"{
            "staged_id": "stg-agent-1",
            "kind": "install",
            "package_id": "linear",
            "package_ref": "linear",
            "tap": "alan-official",
            "version": "1.1.0",
            "commit": "1234567890abcdef",
            "revision": "rev-lin-1",
            "tree_sha256": "cafebabe00000000000000000000000000000000000000000000000000001100",
            "signer_key_id": "targets-key-1",
            "requested_by": "agent",
            "manifest": {
                "schema_version": 2,
                "id": "linear",
                "ownership": "installed",
                "version": "1.1.0",
                "revision": "rev-lin-1"
            },
            "capability_bill": {
                "facet_tags": ["mcp_bridge", "manuals"],
                "mount_paths": ["/mnt/mcp/linear"],
                "command_paths": [],
                "manual_paths": ["linear/SKILL.md"],
                "requested_access": "read_only",
                "allow_network": true,
                "network_domains": ["api.linear.app"],
                "required_secrets": [
                    { "credential_id": "linear_api_key", "env": "LINEAR_API_KEY", "kind": "secret" }
                ],
                "risk_flags": ["unpinned_runner"]
            },
            "manual_diffs": [],
            "pinning_notes": [{
                "target_id": "linear",
                "runner": "npx",
                "package_spec": "@linear/mcp-server",
                "pinned_version": "1.1.0",
                "pinned": false,
                "warning": "Floating npx package spec executes unverified upstream JS"
            }],
            "created_at": "2026-12-25T18:10:00Z"
        }"#,
    )
    .await;

    write_bytes(
        &shell,
        "/mnt/package/installed/github/manifest.json",
        br#"{
            "schema_version": 2,
            "id": "github",
            "ownership": "installed",
            "version": "1.2.0",
            "description": "GitHub FileServer",
            "revision": "rev-gh-1",
            "materialized_fingerprint": "sha256:aaa111",
            "capability_bill": {
                "facet_tags": ["fileserver", "manuals"],
                "mount_paths": ["/mnt/github"],
                "command_paths": [],
                "manual_paths": ["github/SKILL.md"],
                "requested_access": "read_only",
                "allow_network": true,
                "network_domains": ["api.github.com"],
                "required_secrets": [],
                "risk_flags": []
            }
        }"#,
    )
    .await;
    write_bytes(
        &shell,
        "/mnt/package/installed/github/provenance.json",
        br#"{
            "source_kind": "tap",
            "source_name": "alan-official",
            "tap": "alan-official",
            "version": "1.2.0",
            "revision": "rev-gh-1",
            "tree_sha256": "aaa1110000000000000000000000000000000000000000000000000000001200",
            "locked_at": "2026-12-25T17:00:00Z"
        }"#,
    )
    .await;
    write_bytes(
        &shell,
        "/mnt/package/installed/github/binding.json",
        br#"{
            "package_id": "github",
            "mode": "active",
            "access": "read_only",
            "allow_network": true,
            "host_grant_ids": [],
            "allowed_mounts": [],
            "updated_at": "2026-12-25T17:00:00Z"
        }"#,
    )
    .await;
    write_bytes(
        &shell,
        "/mnt/package/installed/github/status",
        br#"{
            "package_id": "github",
            "ownership": "installed",
            "state": "installed",
            "revision": "rev-gh-1",
            "reference_count": 1,
            "binding_mode": "active",
            "risk_flags": [],
            "secrets": [],
            "upgrade_held": true,
            "pending_upgrade_id": "stg-upg-gh-2"
        }"#,
    )
    .await;
    write_bytes(
        &shell,
        "/mnt/package/installed/github/pending_upgrade.json",
        br#"{
            "staged_id": "stg-upg-gh-2",
            "kind": "upgrade",
            "package_id": "github",
            "package_ref": "github",
            "tap": "alan-official",
            "version": "2.0.0",
            "commit": "abcdef1234567890",
            "revision": "rev-gh-2",
            "tree_sha256": "deadbeef00000000000000000000000000000000000000000000000000002000",
            "signer_key_id": "targets-key-1",
            "requested_by": "operator",
            "manifest": {
                "schema_version": 2,
                "id": "github",
                "ownership": "installed",
                "version": "2.0.0",
                "revision": "rev-gh-2"
            },
            "capability_bill": {
                "facet_tags": ["fileserver", "manuals", "commands"],
                "mount_paths": ["/mnt/github"],
                "command_paths": ["/bin/gh-sync"],
                "manual_paths": ["github/SKILL.md"],
                "requested_access": "read_write",
                "allow_network": true,
                "network_domains": ["api.github.com", "uploads.github.com"],
                "required_secrets": [
                    { "credential_id": "github_pat", "env": "GITHUB_TOKEN", "kind": "secret" }
                ],
                "risk_flags": []
            },
            "capability_diff": {
                "expands_authority": true,
                "expansion_reasons": [
                    "Added CLI command /bin/gh-sync",
                    "Added outbound domain uploads.github.com",
                    "Escalated requested access read_only -> read_write"
                ],
                "added_facets": ["commands"],
                "added_commands": ["/bin/gh-sync"],
                "added_network_domains": ["uploads.github.com"],
                "added_secrets": [
                    { "credential_id": "github_pat", "env": "GITHUB_TOKEN", "kind": "secret" }
                ],
                "access_escalated": true,
                "old_requested_access": "read_only",
                "new_requested_access": "read_write"
            },
            "manual_diffs": [{
                "path": "github/SKILL.md",
                "status": "modified",
                "unified_diff": "@@ -1,2 +1,3 @@\n # GitHub\n-Read-only queries.\n+Supports release uploads via /bin/gh-sync.",
                "added_lines": 1,
                "removed_lines": 1
            }],
            "pinning_notes": [],
            "created_at": "2026-12-25T18:15:00Z"
        }"#,
    )
    .await;

    shell
}

#[tokio::test]
async fn phase2_ap_client_projects_taps_lock_staged_reviews_and_pending_upgrades() {
    let shell = make_phase2_shell().await;

    // 1. Taps: official trusted tap loads its index; untrusted pending-TOFU tap keeps index empty.
    let taps = read_taps(&shell).await.expect("read taps");
    assert_eq!(taps.len(), 2);
    assert_eq!(taps[0].alias, "alan-official");
    assert!(taps[0].meta.official && taps[0].meta.trusted && !taps[0].meta.pending_tofu);
    assert_eq!(taps[0].index.packages.len(), 2);
    assert!(taps[0].index.packages[0].attestation.is_some());

    assert_eq!(taps[1].alias, "community");
    assert!(!taps[1].meta.trusted && taps[1].meta.pending_tofu);
    assert!(
        taps[1].index.packages.is_empty(),
        "untrusted tap index MUST stay empty until human TOFU approval"
    );

    // 2. Discover excludes untrusted tap; once trusted, third-party packages show `<tap>/<pkg>`.
    let mut state = QuartermasterPhase2State {
        taps: taps.clone(),
        ..Default::default()
    };
    let hits = state.discover_hits();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].package_ref, "github");
    assert_eq!(hits[0].installed_id, "github");
    assert_eq!(hits[1].package_ref, "linear");
    assert_eq!(
        state.active_tofu_tap().map(|t| t.alias.as_str()),
        Some("community")
    );

    // Simulate human TOFU approval on community tap.
    state.taps[1].meta.trusted = true;
    state.taps[1].meta.pending_tofu = false;
    state.taps[1]
        .index
        .packages
        .push(super::phase2_types::TapIndexPackageEntry {
            id: "postgres-mcp".into(),
            package_ref: "community/postgres-mcp".into(),
            version: "0.3.0".into(),
            description: Some("Community PostgreSQL MCP bridge".into()),
            commit: "99999999".into(),
            artifact_url: "https://example.org/pg-0.3.0.tar.zst".into(),
            tree_sha256: "123400".into(),
            facets: vec!["mcp_bridge".into()],
            network_domains: Vec::new(),
            attestation: None,
        });
    state.discover_query = "postgres".into();
    let filtered = state.discover_hits();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].package_ref, "community/postgres-mcp");
    assert_eq!(filtered[0].installed_id, "community-postgres-mcp");

    // 3. `/mnt/package/lock` (`q.lock`) projection.
    let lock_doc = read_lock_doc(&shell)
        .await
        .expect("read lock")
        .expect("lock doc present");
    assert_eq!(lock_doc.schema_version, 1);
    assert_eq!(lock_doc.packages.len(), 1);
    state.lock_doc = Some(lock_doc);
    let gh_lock = state.lock_entry_for("github").expect("github in lock");
    assert_eq!(gh_lock.tap.as_deref(), Some("alan-official"));
    assert_eq!(gh_lock.signer_key_id.as_deref(), Some("targets-key-1"));

    // 4. Staged reviews (`/mnt/package/staged/<id>/review.json`) + `unpinned_runner` + pinning notes.
    let staged = read_staged_reviews(&shell)
        .await
        .expect("read staged reviews");
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].staged_id, "stg-agent-1");
    assert!(staged[0].is_agent_requested());
    assert!(staged[0].has_unpinned_runner());
    assert_eq!(staged[0].pinning_notes.len(), 1);
    assert_eq!(staged[0].capability_bill.requested_access, "read_only");

    // 5. Installed package with `upgrade_held: true` auto-loads `pending_upgrade.json`.
    let installed = read_installed_packages(&shell)
        .await
        .expect("read installed");
    let gh = installed
        .iter()
        .find(|p| p.id == "github")
        .expect("github installed");
    assert!(gh.status.upgrade_held);
    let upg = gh
        .pending_upgrade
        .as_ref()
        .expect("pending_upgrade.json loaded");
    assert_eq!(upg.staged_id, "stg-upg-gh-2");
    assert!(upg.is_upgrade());
    let diff = upg.capability_diff.as_ref().expect("capability_diff");
    assert!(diff.expands_authority);
    assert!(diff.access_escalated);
    assert_eq!(diff.added_network_domains, vec!["uploads.github.com"]);
    assert_eq!(upg.manual_diffs.len(), 1);
    assert_eq!(upg.manual_diffs[0].path, "github/SKILL.md");
    assert!(upg.manual_diffs[0].unified_diff.contains("gh-sync"));
}

#[tokio::test]
async fn phase2_ctl_flows_cover_tofu_approval_held_upgrade_diff_and_lock_verification() {
    let shell = make_phase2_shell().await;

    // Structured holds (`tap_tofu_required` and `upgrade_held`) MUST return `Ok(Some(res))`
    // even if Package Service reports `success: false`, so the UI renders interactive review cards.
    write_bytes(
        &shell,
        "/mnt/package/result",
        br#"{
            "req-tofu-1": {
                "request_id": "req-tofu-1",
                "action": "tap_tofu_required",
                "success": false,
                "message": "Confirm third-party tap fingerprint before trusting",
                "tap_meta": {
                    "alias": "acme",
                    "url": "https://acme.example/tap.git",
                    "official": false,
                    "trusted": false,
                    "pending_tofu": true,
                    "root_fingerprint": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                }
            },
            "req-hold-1": {
                "request_id": "req-hold-1",
                "action": "upgrade_held",
                "success": false,
                "message": "Upgrade expands authority",
                "staged_review": {
                    "staged_id": "stg-upg-gh-2",
                    "kind": "upgrade",
                    "package_id": "github",
                    "revision": "rev-gh-2",
                    "tree_sha256": "deadbeef"
                }
            }
        }"#,
    )
    .await;

    let tofu_res = write_global_ctl(
        &shell,
        "req-tofu-1",
        &json!({ "op": "tap_add", "request_id": "req-tofu-1", "alias": "acme", "url": "https://acme.example/tap.git" }),
    )
    .await
    .expect("tap_tofu_required returns structured result")
    .expect("result entry");
    assert_eq!(tofu_res.action, "tap_tofu_required");
    assert_eq!(
        tofu_res.tap_meta.as_ref().map(|m| m.alias.as_str()),
        Some("acme")
    );

    let hold_res = write_global_ctl(
        &shell,
        "req-hold-1",
        &json!({ "op": "upgrade_remote", "request_id": "req-hold-1", "package_ref": "github" }),
    )
    .await
    .expect("upgrade_held returns structured result")
    .expect("result entry");
    assert_eq!(hold_res.action, "upgrade_held");
    assert_eq!(
        hold_res
            .staged_review
            .as_ref()
            .map(|r| r.staged_id.as_str()),
        Some("stg-upg-gh-2")
    );

    // Clear static result table and test full `handle_intent` control writes over `aP`.
    write_bytes(&shell, "/mnt/package/result", b"{}").await;
    let session = crate::client::Session {
        shell: shell.clone(),
        boot_id: "boot-p2".into(),
        runtime_dir: std::path::PathBuf::new(),
    };
    let dirty = tokio::sync::Notify::new();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    // Approve Tap TOFU writes exact `expected_fingerprint`.
    handle_intent(
        &session,
        QuartermasterIntent {
            key: "boot-p2".into(),
            op: QuartermasterOp::Phase2(QuartermasterPhase2Op::ApproveTapTofu {
                alias: "community".into(),
                expected_fingerprint:
                    "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            }),
        },
        &dirty,
        &tx,
    )
    .await;
    let ctl_json: serde_json::Value =
        serde_json::from_slice(&shell.cat("/mnt/package/ctl").await.expect("cat ctl"))
            .expect("ctl json");
    assert_eq!(ctl_json["op"], "approve_tap_tofu");
    assert_eq!(ctl_json["alias"], "community");
    assert_eq!(
        ctl_json["expected_fingerprint"],
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );

    // Approve held upgrade writes to `/mnt/package/installed/github/ctl` pinned to `expected_tree_sha256`.
    handle_intent(
        &session,
        QuartermasterIntent {
            key: "boot-p2".into(),
            op: QuartermasterOp::Phase2(QuartermasterPhase2Op::ApproveUpgrade {
                package_id: "github".into(),
                staged_id: Some("stg-upg-gh-2".into()),
                expected_tree_sha256: Some("deadbeef".into()),
            }),
        },
        &dirty,
        &tx,
    )
    .await;
    let item_ctl: serde_json::Value = serde_json::from_slice(
        &shell
            .cat("/mnt/package/installed/github/ctl")
            .await
            .expect("cat item ctl"),
    )
    .expect("item ctl json");
    assert_eq!(item_ctl["op"], "approve_upgrade");
    assert_eq!(item_ctl["staged_id"], "stg-upg-gh-2");
    assert_eq!(item_ctl["expected_tree_sha256"], "deadbeef");

    // Reject held upgrade writes `op: "reject_upgrade"` to item ctl.
    handle_intent(
        &session,
        QuartermasterIntent {
            key: "boot-p2".into(),
            op: QuartermasterOp::Phase2(QuartermasterPhase2Op::RejectUpgrade {
                package_id: "github".into(),
                staged_id: Some("stg-upg-gh-2".into()),
            }),
        },
        &dirty,
        &tx,
    )
    .await;
    let reject_ctl: serde_json::Value = serde_json::from_slice(
        &shell
            .cat("/mnt/package/installed/github/ctl")
            .await
            .expect("cat reject ctl"),
    )
    .expect("reject ctl json");
    assert_eq!(reject_ctl["op"], "reject_upgrade");

    // Verify lock emits `VerifyResult { ok: true, .. }`.
    while rx.try_recv().is_ok() {}
    handle_intent(
        &session,
        QuartermasterIntent {
            key: "boot-p2".into(),
            op: QuartermasterOp::Phase2(QuartermasterPhase2Op::VerifyLocked),
        },
        &dirty,
        &tx,
    )
    .await;
    let verify_upd = rx.try_recv().expect("verify update");
    assert!(matches!(
        verify_upd,
        Update::Quartermaster(QuartermasterUpdate::Phase2(
            QuartermasterPhase2Update::VerifyResult { ok: true, .. }
        ))
    ));
}

#[test]
fn agent_staged_yield_confirmation_and_quartermaster_phase2_controls() {
    // 1. Parse `#46` `package_stage_confirmation` Yield envelope into `PendingRequest`.
    let yield_options = r#"{
        "checkpoint_type": "package_stage_confirmation",
        "capability": "package_stage",
        "options": ["approve", "reject"],
        "default_option": "reject",
        "details": {
            "capability": "package_stage",
            "staged_id": "stg-agent-1",
            "package_id": "linear",
            "tap": "alan-official",
            "version": "1.1.0",
            "tree_sha256": "cafebabe00000000",
            "is_upgrade": false,
            "risk_flags": ["unpinned_runner"],
            "reason": "Need Linear MCP bridge to inspect sprint issues",
            "prompt": "Approve staging linear@1.1.0 from alan-official?"
        }
    }"#;
    let req = PendingRequest::from_files(
        "req-pkg-stage-1",
        "confirmation",
        "Stage Linear package",
        yield_options,
    );
    assert_eq!(req.default_option.as_deref(), Some("reject"));
    assert_eq!(req.capability.as_deref(), Some("package_stage"));
    let meta = req
        .quartermaster
        .as_ref()
        .expect("quartermaster yield metadata parsed");
    assert_eq!(meta.staged_id, "stg-agent-1");
    assert_eq!(meta.package_id, "linear");
    assert_eq!(meta.tap.as_deref(), Some("alan-official"));
    assert!(!meta.is_upgrade);
    assert!(meta.has_unpinned_runner());

    // 2. Mount full Quartermaster + Yield decision card in headless `AgentCoreHarness`.
    let (mut harness, (registry, store)) = nsh_ui_sdk::AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        crate::desktop::install(store);
        let registry = install_agent_bridge(store);
        let attention = Attention {
            key: "boot-p2".into(),
            agent: "/agent/root".into(),
            instance_label: "Root Agent".into(),
            source: "/agent/root/requests/req-pkg-stage-1".into(),
            request: req,
        };
        let ui = crate::components::column()
            .child(super::render(store))
            .child(crate::decision::render_inline(store, attention, || None));
        (ui, (registry, store))
    });

    harness.with_agent(move |_| {
        let mock =
            crate::agent_bridge::tests::mock_live_instance("boot-p2", "/agent/1", "/agent/1");
        store.instances.set(vec![mock]);
        store.select_instance("boot-p2");
        store
            .quartermaster
            .update(|qm| qm.bound_boot = Some("boot-p2".into()));

        // Feed Phase 2 TOFU prompt + staged review updates into Store.
        store.apply_quartermaster_phase2_update(QuartermasterPhase2Update::TapTofuRequired {
            key: "boot-p2".into(),
            tap_meta: TapMetaDoc {
                alias: "community".into(),
                url: "https://example.org/community-tap.git".into(),
                official: false,
                trusted: false,
                pending_tofu: true,
                root_fingerprint:
                    "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                ..Default::default()
            },
        });
        assert_eq!(
            store.quartermaster.with_untracked(|qm| qm.phase2.section),
            QuartermasterSection::Taps
        );

        let review = StagedPackageReviewDto {
            staged_id: "stg-agent-1".into(),
            kind: "upgrade".into(),
            package_id: "linear".into(),
            package_ref: Some("linear".into()),
            tap: Some("alan-official".into()),
            version: Some("1.1.0".into()),
            revision: "rev-lin-1".into(),
            tree_sha256: "cafebabe00000000".into(),
            requested_by: "agent".into(),
            manifest: PackageManifestDoc {
                id: "linear".into(),
                ..Default::default()
            },
            capability_bill: CapabilityBillDto {
                facet_tags: vec!["mcp_bridge".into()],
                requested_access: "read_only".into(),
                allow_network: true,
                network_domains: vec!["api.linear.app".into()],
                risk_flags: vec!["unpinned_runner".into()],
                ..Default::default()
            },
            capability_diff: Some(CapabilityDiffDto {
                expands_authority: true,
                expansion_reasons: vec!["Added network domain api.linear.app".into()],
                added_network_domains: vec!["api.linear.app".into()],
                ..Default::default()
            }),
            manual_diffs: vec![ManualFileDiffDto {
                path: "linear/SKILL.md".into(),
                status: "modified".into(),
                unified_diff: "@@ -1 +1 @@\n-old\n+new".into(),
                added_lines: 1,
                removed_lines: 1,
            }],
            pinning_notes: vec![RunnerPinningNoteDto {
                target_id: "linear".into(),
                runner: "npx".into(),
                package_spec: "@linear/mcp-server".into(),
                pinned_version: Some("1.1.0".into()),
                pinned: false,
                warning: "Unpinned npx runner".into(),
            }],
            ..Default::default()
        };
        store.apply_quartermaster_phase2_update(QuartermasterPhase2Update::StagedReviewReady {
            key: "boot-p2".into(),
            review: Box::new(review),
            message: "Staged linear for review".into(),
        });

        // Clicking "Review in Quartermaster ↗" from Yield opens Quartermaster on Reviews.
        store.open_quartermaster_review(Some("stg-agent-1".into()));
        assert!(store.desktop.contains(&Target::Quartermaster));
        assert_eq!(
            store.quartermaster.with_untracked(|qm| qm.phase2.section),
            QuartermasterSection::Reviews
        );
        assert_eq!(
            store
                .quartermaster
                .with_untracked(|qm| qm.phase2.selected_review_id.clone()),
            Some("stg-agent-1".into())
        );
    });
    harness.flush_tasks();

    // Cycle Discover & Taps & Installed sections so every Phase 2 view builds without panicking.
    for section in QuartermasterSection::ALL {
        harness.with_agent(move |_| store.set_quartermaster_section(section));
        harness.flush_tasks();
    }

    // 3. Channel A controls: non-mutating `QUARTERMASTER_SECTION` works externally;
    //    mutating `QUARTERMASTER_TAP` & `QUARTERMASTER_REVIEW` require `confirmToken` in-process
    //    and are denied on external IPC both unconfirmed AND confirmed.
    harness.with_agent(move |_| {
        let ext_nav = dispatch_external_ipc_request(
            &registry,
            &IpcRequest::new(
                "ext-qm-nav",
                "act",
                json!({
                    "steps": [{
                        "ref": ids::QUARTERMASTER_SECTION,
                        "action": "select",
                        "args": ["discover"]
                    }]
                }),
            ),
        );
        assert!(ext_nav.ok);
        assert_eq!(ext_nav.result.expect("nav result")["ok"], json!(true));
        assert_eq!(
            store.quartermaster.with_untracked(|qm| qm.phase2.section),
            QuartermasterSection::Discover
        );

        let confirm_policy = nsh_ui_sdk::fail_closed_confirm_policy();
        for (control_id, action, args) in [
            (
                ids::QUARTERMASTER_TAP,
                "tap_add",
                vec![json!("community"), json!("https://example.org/tap.git")],
            ),
            (
                ids::QUARTERMASTER_TAP,
                "approve_tap_tofu",
                vec![json!("community"), json!("sha256:aaaa")],
            ),
            (
                ids::QUARTERMASTER_TAP,
                "tap_remove",
                vec![json!("community")],
            ),
            (
                ids::QUARTERMASTER_REVIEW,
                "stage_remote",
                vec![json!("linear"), json!("operator")],
            ),
            (
                ids::QUARTERMASTER_REVIEW,
                "approve_staged",
                vec![json!("stg-agent-1"), json!("cafebabe00000000")],
            ),
            (
                ids::QUARTERMASTER_REVIEW,
                "reject_staged",
                vec![json!("stg-agent-1")],
            ),
            (
                ids::QUARTERMASTER_REVIEW,
                "approve_upgrade",
                vec![json!("github"), json!("stg-upg-gh-2"), json!("deadbeef")],
            ),
            (
                ids::QUARTERMASTER_REVIEW,
                "reject_upgrade",
                vec![json!("github"), json!("stg-upg-gh-2")],
            ),
            (ids::QUARTERMASTER_REVIEW, "verify_lock", vec![]),
            (ids::QUARTERMASTER_REVIEW, "sync_locked", vec![]),
        ] {
            let step = json!({
                "ref": control_id,
                "action": action,
                "args": args
            });
            let challenge_resp = nsh_ui_sdk::dispatch_ipc_request(
                &registry,
                &IpcRequest::new("p2-challenge", "act", json!({ "steps": [step] })),
                Some(&confirm_policy),
            );
            assert!(challenge_resp.ok);
            let challenge = challenge_resp.result.expect("challenge result");
            assert_eq!(
                challenge["ok"],
                json!(false),
                "unconfirmed {control_id}::{action} must require confirmToken"
            );
            let token = challenge["results"][0]["confirmToken"]
                .as_str()
                .unwrap_or_else(|| {
                    panic!("expected confirmToken for {control_id}::{action}: {challenge}")
                })
                .to_string();
            assert!(!token.is_empty());

            let mut confirmed_step = step.clone();
            confirmed_step["confirmToken"] = json!(token);

            // External Channel A denies BOTH unconfirmed and confirmed mutating calls.
            for ext_step in [step, confirmed_step.clone()] {
                let ext = dispatch_external_ipc_request(
                    &registry,
                    &IpcRequest::new("ext-p2-deny", "act", json!({ "steps": [ext_step] })),
                );
                assert!(ext.ok);
                assert_eq!(
                    ext.result.expect("ext result")["ok"],
                    json!(false),
                    "external IPC must deny {control_id}::{action}"
                );
            }

            // In-process replay with valid confirmToken passes the confirmation gate.
            let confirmed = nsh_ui_sdk::dispatch_ipc_request(
                &registry,
                &IpcRequest::new("p2-confirm", "act", json!({ "steps": [confirmed_step] })),
                Some(&confirm_policy),
            );
            assert!(confirmed.ok);
            assert_eq!(
                confirmed.result.expect("confirmed result")["ok"],
                json!(true),
                "confirmed {control_id}::{action} should succeed"
            );
        }
    });
}

#[test]
fn third_party_tap_installed_matching_upgrade_ref_utf8_truncation_and_timeout_regressions() {
    use super::ap_client::REMOTE_CTL_TIMEOUT;
    use super::discover::{is_hit_installed, short_digest};
    use super::inspector::resolve_upgrade_ref;
    use super::phase2_types::{PackageLockEntryDoc, TapSearchHit};
    use super::review::short_hash;
    use super::types::{InstalledPackageView, PackageProvenanceDoc};

    // 1. Third-party Tap hit matches canonical `installed_id` (`community-notes`), not bare `notes`.
    let official_notes = InstalledPackageView {
        id: "notes".into(),
        provenance: PackageProvenanceDoc {
            tap: Some("alan-official".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let community_hit = TapSearchHit {
        tap: "community".into(),
        official: false,
        id: "notes".into(),
        package_ref: "community/notes".into(),
        installed_id: "community-notes".into(),
        version: "0.2.0".into(),
        ..Default::default()
    };
    assert!(
        !is_hit_installed(std::slice::from_ref(&official_notes), &community_hit),
        "unrelated official `notes` must NOT mark `community/notes` as installed"
    );
    let community_installed = InstalledPackageView {
        id: "community-notes".into(),
        provenance: PackageProvenanceDoc {
            tap: Some("community".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(is_hit_installed(
        std::slice::from_ref(&community_installed),
        &community_hit
    ));

    // 2. Inspector upgrade fallback strips `<tap>-` prefix so it never double-prefixes.
    assert_eq!(
        resolve_upgrade_ref(&community_installed, None).as_deref(),
        Some("community/notes")
    );
    assert_eq!(
        resolve_upgrade_ref(&official_notes, None).as_deref(),
        Some("notes")
    );
    let lock_override = PackageLockEntryDoc {
        id: "community-notes".into(),
        package_ref: Some("community/notes".into()),
        ..Default::default()
    };
    assert_eq!(
        resolve_upgrade_ref(&community_installed, Some(&lock_override)).as_deref(),
        Some("community/notes")
    );

    // 3. Remote control timeout exceeds RemoteFetchLimits default (30s).
    assert!(REMOTE_CTL_TIMEOUT >= std::time::Duration::from_secs(45));

    // 4. UTF-8 multi-byte strings never panic on digest/hash truncation.
    let multibyte = "sha256:中文测试字符串🎉🚀🔥校验值";
    assert_eq!(short_digest(multibyte).chars().count(), 17);
    assert_eq!(short_hash(multibyte).chars().count(), 15);
}
