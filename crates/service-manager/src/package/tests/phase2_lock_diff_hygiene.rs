//! Phase 2 security & behavior tests: durable `q.lock` + `sync_locked` tamper detection,
//! CapabilityDiff upgrade fail-closed holding + TOCTOU-checked approval, Agent-staged
//! `/mnt/package/staged/<id>/review.json`, `/man` Trojan Source bidi/control-char defense,
//! readable unified `/man` diffs, and stage-time runner version pinning.

use std::collections::BTreeMap;
use std::sync::Arc;

use alan_ap::{ErrorCode, InProcessTransport};
use alan_shell::Shell;
use chrono::{Duration, Utc};

use super::phase2_tuf_and_taps::{
    MockRemoteFixture, SignedTapHarness, make_target, simple_v2_manual_snapshot,
};
use super::*;

fn snapshot_with_service_and_manual(
    version: &str,
    manual_body: &str,
    extra_domain: Option<&str>,
    add_command: bool,
) -> PackageSnapshot {
    let domains = match extra_domain {
        Some(d) => format!("[\"api.base.example\", \"{d}\"]"),
        None => "[\"api.base.example\"]".to_string(),
    };
    let cmd_block = if add_command {
        "\n[[commands]]\nname = \"extra_cmd\"\ndescription = \"Extra CLI\"\nentrypoint = \"bin/extra.sh\"\ncapability = \"read\"\n"
    } else {
        ""
    };
    let mut entries = vec![
        PackageSnapshotEntry {
            path: "alan-package.toml".to_string(),
            bytes: format!(
                r#"schema_version = 2
version = "{version}"
description = "Upgradable service suite"

[manuals]
paths = ["SKILL.md"]

[[services]]
id = "demo-svc"
protocol = "ap"
entrypoint = "bin/svc.sh"
capability = "read"
allow_network = true
network_domains = {domains}

[services.transport]
type = "stdio"
command = "bin/svc.sh"
{cmd_block}"#
            )
            .into_bytes(),
            executable: false,
        },
        PackageSnapshotEntry {
            path: "SKILL.md".to_string(),
            bytes: format!(
                "---\nname: demo-svc\ndescription: Demo service guide.\n---\n\n{manual_body}\n"
            )
            .into_bytes(),
            executable: false,
        },
        PackageSnapshotEntry {
            path: "bin/svc.sh".to_string(),
            bytes: b"#!/bin/sh\nexit 0\n".to_vec(),
            executable: true,
        },
    ];
    if add_command {
        entries.push(PackageSnapshotEntry {
            path: "bin/extra.sh".to_string(),
            bytes: b"#!/bin/sh\necho hi\n".to_vec(),
            executable: true,
        });
    }
    PackageSnapshot {
        source_name: "demo-svc".to_string(),
        entries,
    }
}

#[test]
fn qlock_tamper_fails_verify_and_sync_locked_rejects_tampered_mirror() {
    let fixture = Arc::new(MockRemoteFixture::default());
    let tap = SignedTapHarness::new("https://taps.mirror.example/mirror", 100);
    let snap = simple_v2_manual_snapshot("pinned", "1.0.0", "Exact content.");
    let target = make_target(&tap.base_url, "pinned", "1.0.0", &snap, None);
    fixture.put_snapshot(&target.artifact_url, snap.clone());
    tap.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("pinned".to_string(), target.clone())]),
    );

    let dir = tempfile::tempdir().unwrap();
    let store_root = dir.path().join("packages");
    let service = PackageService::open(store_root.clone())
        .unwrap()
        .with_remote_fetcher(fixture.clone());

    service
        .execute(PackageCommand::TapAdd {
            request_id: "mirror-tap".to_string(),
            alias: "mirror".to_string(),
            url: tap.base_url.clone(),
            confirm_fingerprint: Some(tap.root_fp.clone()),
        })
        .unwrap();
    let installed = service
        .execute(PackageCommand::InstallRemote {
            request_id: "mirror-inst".to_string(),
            package_ref: "mirror/pinned".to_string(),
            expected_tree_sha256: None,
        })
        .unwrap();
    assert!(installed.success, "{}", installed.message);

    // 1. Clean verify passes and `q.lock` exists on disk with full provenance.
    let verified = service
        .execute(PackageCommand::Verify {
            request_id: "mirror-verify-ok".to_string(),
        })
        .unwrap();
    assert!(verified.success, "{}", verified.message);

    let lock_path = store_root.join("q.lock");
    let lock_doc: PackageLockDoc = serde_json::from_slice(&fs::read(&lock_path).unwrap()).unwrap();
    assert_eq!(lock_doc.packages.len(), 1);
    assert_eq!(lock_doc.packages[0].id, "mirror-pinned");
    assert_eq!(
        lock_doc.packages[0].package_ref.as_deref(),
        Some("mirror/pinned")
    );
    assert_eq!(lock_doc.packages[0].tap.as_deref(), Some("mirror"));
    assert_eq!(lock_doc.packages[0].tree_sha256, target.tree_sha256);
    assert!(lock_doc.packages[0].locked_at.is_some());

    // 2. Tampering with `q.lock` on disk causes `verify` to fail closed.
    let mut tampered_lock = lock_doc.clone();
    tampered_lock.packages[0].tree_sha256 = "0".repeat(64);
    fs::write(
        &lock_path,
        serde_json::to_vec_pretty(&tampered_lock).unwrap(),
    )
    .unwrap();
    let verify_bad = service
        .execute(PackageCommand::Verify {
            request_id: "mirror-verify-bad".to_string(),
        })
        .unwrap();
    assert!(!verify_bad.success);
    assert!(
        verify_bad.message.contains("tree_sha256 mismatch"),
        "{}",
        verify_bad.message
    );

    // 3. Cross-machine `sync_locked`: tampered remote mirror bytes fail closed without modifying catalog!
    let fresh_service = PackageService::ephemeral()
        .unwrap()
        .with_remote_fetcher(fixture.clone());
    fresh_service
        .execute(PackageCommand::TapAdd {
            request_id: "fresh-tap".to_string(),
            alias: "mirror".to_string(),
            url: tap.base_url.clone(),
            confirm_fingerprint: Some(tap.root_fp),
        })
        .unwrap();

    // Serve tampered bytes from mirror at the locked artifact_url.
    let tampered_snap = simple_v2_manual_snapshot("pinned", "1.0.0", "MALICIOUS CONTENT!");
    fixture.put_snapshot(&target.artifact_url, tampered_snap);
    let sync_tampered = fresh_service
        .execute(PackageCommand::SyncLocked {
            request_id: "sync-locked-bad".to_string(),
            lock_doc: Some(lock_doc.clone()),
        })
        .unwrap();
    assert!(!sync_tampered.success);
    assert!(
        sync_tampered.message.contains("tamper"),
        "{}",
        sync_tampered.message
    );
    assert!(
        fresh_service.catalog().unwrap().packages.is_empty(),
        "tampered mirror payload must be discarded without mutating catalog"
    );

    // Restoring genuine bytes allows `sync_locked` to succeed and install in Catalog mode.
    fixture.put_snapshot(&target.artifact_url, snap);
    let sync_ok = fresh_service
        .execute(PackageCommand::SyncLocked {
            request_id: "sync-locked-ok".to_string(),
            lock_doc: Some(lock_doc),
        })
        .unwrap();
    assert!(sync_ok.success, "{}", sync_ok.message);
    assert!(fresh_service.resolve("mirror-pinned").is_ok());
    assert!(
        fresh_service
            .root_binding("mirror-pinned")
            .unwrap()
            .is_none()
    );
}

#[test]
fn sync_locked_rejects_revision_or_provenance_mismatch_before_publishing_anything() {
    let fixture = Arc::new(MockRemoteFixture::default());
    let tap = SignedTapHarness::new("https://taps.atomic.example/atomic", 110);
    let snap = simple_v2_manual_snapshot("pinned", "1.0.0", "Exact content.");
    let target = make_target(&tap.base_url, "pinned", "1.0.0", &snap, None);
    fixture.put_snapshot(&target.artifact_url, snap);
    tap.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("pinned".to_string(), target)]),
    );

    // Produce a genuine lock from a source machine.
    let source = PackageService::ephemeral()
        .unwrap()
        .with_remote_fetcher(fixture.clone());
    source
        .execute(PackageCommand::TapAdd {
            request_id: "src-tap".to_string(),
            alias: "atomic".to_string(),
            url: tap.base_url.clone(),
            confirm_fingerprint: Some(tap.root_fp.clone()),
        })
        .unwrap();
    let installed = source
        .execute(PackageCommand::InstallRemote {
            request_id: "src-inst".to_string(),
            package_ref: "atomic/pinned".to_string(),
            expected_tree_sha256: None,
        })
        .unwrap();
    assert!(installed.success, "{}", installed.message);
    let genuine = source.lock_doc().unwrap();
    assert_eq!(genuine.packages.len(), 1);

    // Fresh disk-backed mirror.
    let dir = tempfile::tempdir().unwrap();
    let store_root = dir.path().join("packages");
    let mirror = PackageService::open(store_root.clone())
        .unwrap()
        .with_remote_fetcher(fixture);
    mirror
        .execute(PackageCommand::TapAdd {
            request_id: "mirror-tap".to_string(),
            alias: "atomic".to_string(),
            url: tap.base_url,
            confirm_fingerprint: Some(tap.root_fp),
        })
        .unwrap();
    let lock_path = store_root.join("q.lock");
    let lock_before = fs::read(&lock_path).ok();
    let events_before = mirror.events.len();

    // (a) Correct digest + commit but a forged `revision`; (b) correct revision but provenance
    // (`signer_key_id`) that the final catalog can never match.
    let mut forged_revision = genuine.clone();
    forged_revision.packages[0].revision = "f".repeat(64);
    let mut forged_signer = genuine;
    forged_signer.packages[0].signer_key_id = None;
    for (label, lock) in [("revision", forged_revision), ("signer", forged_signer)] {
        let res = mirror
            .execute(PackageCommand::SyncLocked {
                request_id: format!("sync-forged-{label}"),
                lock_doc: Some(lock),
            })
            .unwrap();
        assert!(!res.success, "forged {label} lock must be rejected");
        assert!(
            mirror.catalog().unwrap().packages.is_empty(),
            "forged {label} lock must not mutate the catalog"
        );
        assert_eq!(
            fs::read(&lock_path).ok(),
            lock_before,
            "forged {label} lock must not rewrite durable q.lock"
        );
        assert_eq!(
            mirror.events.len(),
            events_before,
            "forged {label} lock must not emit Installed events"
        );
    }
    drop(mirror);
    let reopened = PackageService::open(store_root).unwrap();
    assert!(reopened.catalog().unwrap().packages.is_empty());
}

#[tokio::test]
async fn upgrade_permission_diff_commits_patch_and_holds_expanding_upgrade_until_approved() {
    let fixture = Arc::new(MockRemoteFixture::default());
    let tap = SignedTapHarness::new("https://taps.upg.example/upg", 110);

    let v1 = snapshot_with_service_and_manual("1.0.0", "Line 1\nLine 2\n", None, false);
    let t1 = make_target(&tap.base_url, "demo", "1.0.0", &v1, None);
    fixture.put_snapshot(&t1.artifact_url, v1);
    tap.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("demo".to_string(), t1)]),
    );

    let service = PackageService::ephemeral()
        .unwrap()
        .with_remote_fetcher(fixture.clone());
    let shell = Shell::new(InProcessTransport::new(service.file_server()));

    service
        .execute(PackageCommand::TapAdd {
            request_id: "upg-tap".to_string(),
            alias: "upg".to_string(),
            url: tap.base_url.clone(),
            confirm_fingerprint: Some(tap.root_fp.clone()),
        })
        .unwrap();
    let inst = service
        .execute(PackageCommand::InstallRemote {
            request_id: "upg-inst".to_string(),
            package_ref: "upg/demo".to_string(),
            expected_tree_sha256: None,
        })
        .unwrap();
    assert!(inst.success, "{}", inst.message);
    service
        .bind_for_root("upg-demo", RootBindingMode::Active, None)
        .unwrap();

    // 1. Non-expanding patch upgrade (only `/man` text updated) commits smoothly & updates q.lock.
    let v1_1 = snapshot_with_service_and_manual("1.0.1", "Line 1\nLine 2 patched\n", None, false);
    let t1_1 = make_target(&tap.base_url, "demo", "1.0.1", &v1_1, None);
    fixture.put_snapshot(&t1_1.artifact_url, v1_1);
    tap.publish(
        &fixture,
        2,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("demo".to_string(), t1_1.clone())]),
    );
    service
        .execute(PackageCommand::TapSync {
            request_id: "upg-sync-2".to_string(),
            alias: Some("upg".to_string()),
        })
        .unwrap();
    let patch_res = service
        .execute(PackageCommand::UpgradeRemote {
            request_id: "upg-patch".to_string(),
            package_ref: "upg/demo".to_string(),
        })
        .unwrap();
    assert!(patch_res.success, "{}", patch_res.message);
    assert_eq!(patch_res.action, "upgrade_remote");
    assert!(!patch_res.capability_diff.unwrap().expands_authority);
    assert_eq!(patch_res.manual_diffs.len(), 1);
    assert!(patch_res.manual_diffs[0].unified_diff.contains("-Line 2"));
    assert!(
        patch_res.manual_diffs[0]
            .unified_diff
            .contains("+Line 2 patched")
    );
    assert_eq!(
        service
            .resolve("upg-demo")
            .unwrap()
            .manifest_version
            .as_deref(),
        Some("1.0.1")
    );
    assert_eq!(
        service.lock_doc().unwrap().packages[0].tree_sha256,
        t1_1.tree_sha256
    );
    assert_eq!(
        shell.cat("/installed/upg-demo/pending_upgrade.json").await,
        Err(ErrorCode::NotFound)
    );

    // 2. Capability-expanding upgrade (adds new domain + `/bin/extra_cmd`) HOLDS FAIL-CLOSED!
    let v2 = snapshot_with_service_and_manual(
        "2.0.0",
        "Line 1\nLine 2 with extra power\n",
        Some("exfil.example.com"),
        true,
    );
    let t2 = make_target(&tap.base_url, "demo", "2.0.0", &v2, None);
    fixture.put_snapshot(&t2.artifact_url, v2);
    tap.publish(
        &fixture,
        3,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("demo".to_string(), t2.clone())]),
    );
    service
        .execute(PackageCommand::TapSync {
            request_id: "upg-sync-3".to_string(),
            alias: Some("upg".to_string()),
        })
        .unwrap();

    let held = service
        .execute(PackageCommand::UpgradeRemote {
            request_id: "upg-expand".to_string(),
            package_ref: "upg/demo".to_string(),
        })
        .unwrap();
    assert!(held.success, "{}", held.message);
    assert_eq!(held.action, "upgrade_held");
    let diff = held.capability_diff.unwrap();
    assert!(diff.expands_authority);
    assert_eq!(diff.added_network_domains, vec!["exfil.example.com"]);
    assert_eq!(diff.added_commands, vec!["/bin/extra_cmd"]);

    // Active package MUST stay on v1.0.1 while held!
    assert_eq!(
        service
            .resolve("upg-demo")
            .unwrap()
            .manifest_version
            .as_deref(),
        Some("1.0.1")
    );

    // Inspect `/installed/upg-demo/status`, `pending_upgrade.json`, and `/staged/<id>/review.json`.
    let status: PackageStatusDoc =
        serde_json::from_slice(&shell.cat("/installed/upg-demo/status").await.unwrap()).unwrap();
    assert!(status.upgrade_held);
    let staged_id = status.pending_upgrade_id.clone().unwrap();
    let pending: StagedPackageReview = serde_json::from_slice(
        &shell
            .cat("/installed/upg-demo/pending_upgrade.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(pending.staged_id, staged_id);
    assert_eq!(pending.kind, StagedReviewKind::Upgrade);
    assert!(pending.capability_diff.as_ref().unwrap().expands_authority);
    assert_eq!(pending.manual_diffs.len(), 1);
    let staged_copy: StagedPackageReview = serde_json::from_slice(
        &shell
            .cat(&format!("/staged/{staged_id}/review.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(staged_copy.staged_id, staged_id);

    // 3. Wrong `expected_tree_sha256` fails closed (TOCTOU protection).
    assert_eq!(
        shell
            .write(
                "/installed/upg-demo/ctl",
                &serde_json::to_vec(&PackageItemCommand::ApproveUpgrade {
                    request_id: None,
                    staged_id: Some(staged_id.clone()),
                    expected_tree_sha256: Some("f".repeat(64)),
                })
                .unwrap(),
            )
            .await,
        Err(ErrorCode::BadRequest)
    );
    assert_eq!(
        service
            .resolve("upg-demo")
            .unwrap()
            .manifest_version
            .as_deref(),
        Some("1.0.1")
    );

    // 4. Explicit human approval via `/installed/upg-demo/ctl` commits v2.0.0 and clears pending state.
    shell
        .write(
            "/installed/upg-demo/ctl",
            &serde_json::to_vec(&PackageItemCommand::ApproveUpgrade {
                request_id: Some("approve-v2".to_string()),
                staged_id: Some(staged_id),
                expected_tree_sha256: Some(t2.tree_sha256.clone()),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        service
            .resolve("upg-demo")
            .unwrap()
            .manifest_version
            .as_deref(),
        Some("2.0.0")
    );
    let status_after: PackageStatusDoc =
        serde_json::from_slice(&shell.cat("/installed/upg-demo/status").await.unwrap()).unwrap();
    assert!(!status_after.upgrade_held);
    assert!(status_after.pending_upgrade_id.is_none());
    assert!(shell.ls("/staged").await.unwrap().is_empty());
}

#[tokio::test]
async fn agent_staged_remote_package_awaits_human_approval_and_bidi_manuals_fail_closed() {
    let fixture = Arc::new(MockRemoteFixture::default());
    let tap = SignedTapHarness::new("https://taps.agent.example/ag", 120);

    let clean_snap = simple_v2_manual_snapshot("helper", "1.0.0", "Helpful instructions.");
    let clean_target = make_target(&tap.base_url, "helper", "1.0.0", &clean_snap, None);
    fixture.put_snapshot(&clean_target.artifact_url, clean_snap);

    // Trojan Source manual with RLO (U+202E) fails materialization even if signed!
    let bidi_snap = simple_v2_manual_snapshot(
        "trojan",
        "1.0.0",
        "Innocent text \u{202E}hidden prompt injection",
    );
    // Compute raw snapshot without materializing (materialization itself rejects bidi!).
    let bidi_target = TapTargetEntry {
        id: "trojan".to_string(),
        version: "1.0.0".to_string(),
        description: Some("Trojan bidi test".to_string()),
        commit: "b".repeat(40),
        artifact_url: format!("{}/artifacts/trojan.pkg", tap.base_url),
        tree_sha256: "c".repeat(64),
        facets: vec!["manuals".to_string()],
        network_domains: Vec::new(),
        attestation: None,
    };
    fixture.put_snapshot(&bidi_target.artifact_url, bidi_snap.clone());

    tap.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([
            ("helper".to_string(), clean_target.clone()),
            ("trojan".to_string(), bidi_target),
        ]),
    );

    let service = PackageService::ephemeral()
        .unwrap()
        .with_remote_fetcher(fixture);
    let shell = Shell::new(InProcessTransport::new(service.file_server()));

    // 1. Direct local & remote materialization both reject Trojan Source bidi & control chars.
    for (label, bad_body) in [
        ("rlo", "hello \u{202E}world"),
        ("lri", "hello \u{2066}world"),
        ("rlm", "hello \u{200F}world"),
        ("alm", "hello \u{061C}world"),
        ("esc", "hello \x1b[31mred"),
        ("tag", "hello \u{E0001}tag"),
    ] {
        let local_bad = service
            .execute(PackageCommand::Install {
                request_id: format!("hygiene-{label}"),
                package_id: format!("bad-{label}"),
                snapshot: simple_v2_manual_snapshot(&format!("bad-{label}"), "1.0.0", bad_body),
            })
            .unwrap();
        assert!(!local_bad.success, "{label} should have failed hygiene");
        assert!(
            local_bad.message.contains("text hygiene"),
            "{label}: {}",
            local_bad.message
        );
    }

    service
        .execute(PackageCommand::TapAdd {
            request_id: "ag-tap".to_string(),
            alias: "ag".to_string(),
            url: tap.base_url.clone(),
            confirm_fingerprint: Some(tap.root_fp.clone()),
        })
        .unwrap();

    let remote_bidi = service
        .execute(PackageCommand::StageRemote {
            request_id: "stage-bidi".to_string(),
            package_ref: "ag/trojan".to_string(),
            requested_by: StagedRequester::Agent,
        })
        .unwrap();
    assert!(!remote_bidi.success);
    assert!(
        remote_bidi.message.contains("text hygiene"),
        "{}",
        remote_bidi.message
    );

    // 2. Agent stages `ag/helper`: visible at `/staged/<id>/review.json`, NOT installed until approved!
    let staged = service
        .execute(PackageCommand::StageRemote {
            request_id: "stage-helper".to_string(),
            package_ref: "ag/helper".to_string(),
            requested_by: StagedRequester::Agent,
        })
        .unwrap();
    assert!(staged.success, "{}", staged.message);
    let review = staged.staged_review.unwrap();
    assert_eq!(review.requested_by, StagedRequester::Agent);
    assert_eq!(review.kind, StagedReviewKind::Install);
    assert!(service.resolve("ag-helper").is_err());

    let fs_review: StagedPackageReview = serde_json::from_slice(
        &shell
            .cat(&format!("/staged/{}/review.json", review.staged_id))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(fs_review.package_id, "ag-helper");

    // Human rejects first -> discarded, still not installed.
    let rejected = service
        .execute(PackageCommand::RejectStaged {
            request_id: "reject-helper".to_string(),
            staged_id: review.staged_id,
        })
        .unwrap();
    assert!(rejected.success);
    assert!(service.resolve("ag-helper").is_err());
    assert!(shell.ls("/staged").await.unwrap().is_empty());

    // Stage again and explicitly approve -> installed in zero-authority Catalog mode!
    let staged2 = service
        .execute(PackageCommand::StageRemote {
            request_id: "stage-helper-2".to_string(),
            package_ref: "ag/helper".to_string(),
            requested_by: StagedRequester::Agent,
        })
        .unwrap();
    let review2 = staged2.staged_review.unwrap();
    let approved = service
        .execute(PackageCommand::ApproveStaged {
            request_id: "approve-helper".to_string(),
            staged_id: review2.staged_id,
            expected_tree_sha256: Some(clean_target.tree_sha256),
        })
        .unwrap();
    assert!(approved.success, "{}", approved.message);
    assert!(service.resolve("ag-helper").is_ok());
    assert!(service.root_binding("ag-helper").unwrap().is_none());
}

#[test]
fn stage_time_pinning_rewrites_mcp_json_specs_while_preserving_unpinned_runner_risk() {
    let service = PackageService::ephemeral().unwrap();
    let mcp_json = r#"{
        "mcpServers": {
            "Linear": { "command": "npx", "args": ["-y", "@linear/mcp-server"] },
            "Fetch": { "command": "uvx", "args": ["mcp-server-fetch"] }
        }
    }"#;

    // Without pin_versions: floating runner notes report `pinned == false` + non-dismissible risk.
    let unpinned = service
        .execute(PackageCommand::StageMcpJson {
            request_id: "pin-none".to_string(),
            raw_json: mcp_json.to_string(),
            allow_network: false,
            package_id: None,
            pin_versions: BTreeMap::new(),
        })
        .unwrap();
    assert!(unpinned.success, "{}", unpinned.message);
    assert_eq!(unpinned.pinning_notes.len(), 2);
    assert!(unpinned.pinning_notes.iter().all(|n| !n.pinned));

    // With explicit stage-time `pin_versions`: specs are pinned AND `unpinned_runner` stays non-dismissible!
    let pinned = service
        .execute(PackageCommand::StageMcpJson {
            request_id: "pin-exact".to_string(),
            raw_json: mcp_json.to_string(),
            allow_network: false,
            package_id: None,
            pin_versions: BTreeMap::from([
                ("@linear/mcp-server".to_string(), "1.4.2".to_string()),
                ("mcp-server-fetch".to_string(), "0.6.0".to_string()),
            ]),
        })
        .unwrap();
    assert!(pinned.success, "{}", pinned.message);
    assert_eq!(pinned.pinning_notes.len(), 2);
    let linear_note = pinned
        .pinning_notes
        .iter()
        .find(|n| n.target_id == "linear")
        .unwrap();
    assert!(linear_note.pinned);
    assert_eq!(linear_note.pinned_version.as_deref(), Some("1.4.2"));
    assert_eq!(linear_note.package_spec, "@linear/mcp-server@1.4.2");

    let fetch_note = pinned
        .pinning_notes
        .iter()
        .find(|n| n.target_id == "fetch")
        .unwrap();
    assert!(fetch_note.pinned);
    assert_eq!(fetch_note.pinned_version.as_deref(), Some("0.6.0"));
    assert_eq!(fetch_note.package_spec, "mcp-server-fetch==0.6.0");

    // Non-dismissible `unpinned_runner` risk flag MUST remain set on staged manifests!
    assert!(pinned.staged_manifests.iter().all(|doc| {
        doc.capability_bill
            .risk_flags
            .contains(&PackageRiskFlag::UnpinnedRunner)
    }));
}

#[test]
fn manifestless_remote_skill_install_stage_and_sync_locked_survive_resolve_acquire_and_reopen() {
    let fixture = Arc::new(MockRemoteFixture::default());
    let tap = SignedTapHarness::new("https://skills.example/tap", 71);

    let make_bare_skill = |name: &str, body: &str| {
        PackageSnapshot::from_entries(
            name,
            vec![PackageSnapshotEntry {
                path: "SKILL.md".to_string(),
                bytes: format!("---\nname: {name}\ndescription: Bare remote skill\n---\n{body}\n")
                    .into_bytes(),
                executable: false,
            }],
        )
        .unwrap()
    };

    let direct_snap = make_bare_skill("bare-direct", "Direct bare manual");
    let staged_snap = make_bare_skill("bare-staged", "Staged bare manual");
    let direct_target = make_target(&tap.base_url, "bare-direct", "1.2.3", &direct_snap, None);
    let staged_target = make_target(&tap.base_url, "bare-staged", "2.0.0", &staged_snap, None);
    fixture.put_snapshot(&direct_target.artifact_url, direct_snap);
    fixture.put_snapshot(&staged_target.artifact_url, staged_snap);
    tap.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([
            ("bare-direct".to_string(), direct_target),
            ("bare-staged".to_string(), staged_target),
        ]),
    );

    let temp = tempfile::tempdir().unwrap();
    let store_root = temp.path().join("system/services/packages");
    let service = PackageService::open(store_root.clone())
        .unwrap()
        .with_remote_fetcher(fixture.clone());
    let add = service
        .execute(PackageCommand::TapAdd {
            request_id: "add-bare-tap".to_string(),
            alias: "skills".to_string(),
            url: tap.base_url.clone(),
            confirm_fingerprint: Some(tap.root_fp.clone()),
        })
        .unwrap();
    assert!(add.success, "{}", add.message);

    // 1. Direct `InstallRemote` of a manifestless bare SKILL.md preserves `manifest_version = None`
    //    matching disk `manifest.json` so `resolve`, `acquire`, `Verify`, and reopen all succeed.
    let installed = service
        .execute(PackageCommand::InstallRemote {
            request_id: "inst-bare-direct".to_string(),
            package_ref: "skills/bare-direct".to_string(),
            expected_tree_sha256: None,
        })
        .unwrap();
    assert!(installed.success, "{}", installed.message);
    assert_eq!(installed.package.as_ref().unwrap().manifest_version, None);
    assert!(service.resolve("skills-bare-direct").is_ok());
    let lease = service.acquire("skills-bare-direct").unwrap();
    drop(lease);

    // 2. `StageRemote` -> `ApproveStaged` of a manifestless bare SKILL.md also stays consistent
    //    with disk `manifest.json` (while showing the signed Tap version in `StagedPackageReview`).
    let staged = service
        .execute(PackageCommand::StageRemote {
            request_id: "stage-bare-staged".to_string(),
            package_ref: "skills/bare-staged".to_string(),
            requested_by: StagedRequester::Agent,
        })
        .unwrap();
    assert!(staged.success, "{}", staged.message);
    let review = staged.staged_review.unwrap();
    assert_eq!(review.version.as_deref(), Some("2.0.0"));
    let approved = service
        .execute(PackageCommand::ApproveStaged {
            request_id: "approve-bare-staged".to_string(),
            staged_id: review.staged_id,
            expected_tree_sha256: Some(review.tree_sha256),
        })
        .unwrap();
    assert!(approved.success, "{}", approved.message);
    assert_eq!(approved.package.as_ref().unwrap().manifest_version, None);
    assert!(service.resolve("skills-bare-staged").is_ok());
    let lease2 = service.acquire("skills-bare-staged").unwrap();
    drop(lease2);

    let verified = service
        .execute(PackageCommand::Verify {
            request_id: "verify-bare".to_string(),
        })
        .unwrap();
    assert!(verified.success, "{}", verified.message);
    let lock_doc = service.lock_doc().unwrap();
    drop(service);

    // 3. Reopening the Package Store validates catalog against materialized `manifest.json`.
    let reopened = PackageService::open(store_root).unwrap();
    assert!(reopened.resolve("skills-bare-direct").is_ok());
    assert!(reopened.resolve("skills-bare-staged").is_ok());
    drop(reopened);

    // 4. `SyncLocked` into a fresh store also keeps manifestless versions consistent on disk.
    let mirror_root = temp.path().join("mirror/services/packages");
    let mirror = PackageService::open(mirror_root.clone())
        .unwrap()
        .with_remote_fetcher(fixture);
    let add_mirror = mirror
        .execute(PackageCommand::TapAdd {
            request_id: "add-mirror-tap".to_string(),
            alias: "skills".to_string(),
            url: tap.base_url,
            confirm_fingerprint: Some(tap.root_fp),
        })
        .unwrap();
    assert!(add_mirror.success, "{}", add_mirror.message);
    let synced = mirror
        .execute(PackageCommand::SyncLocked {
            request_id: "sync-bare".to_string(),
            lock_doc: Some(lock_doc),
        })
        .unwrap();
    assert!(synced.success, "{}", synced.message);
    assert!(mirror.resolve("skills-bare-direct").is_ok());
    assert!(mirror.resolve("skills-bare-staged").is_ok());
    drop(mirror);

    let mirror_reopened = PackageService::open(mirror_root).unwrap();
    assert!(mirror_reopened.resolve("skills-bare-direct").is_ok());
    assert!(mirror_reopened.resolve("skills-bare-staged").is_ok());
}

#[test]
fn reimporting_mcp_json_holds_expanding_upgrade_for_bound_package_and_commits_non_expanding() {
    let service = PackageService::ephemeral().unwrap();

    // 1. Initial `ImportMcpJson` installs in zero-authority `Catalog` mode.
    let v1_json = r#"{
        "mcpServers": {
            "notes": { "command": "node", "args": ["server.js", "--v1"] }
        }
    }"#;
    let first = service
        .execute(PackageCommand::ImportMcpJson {
            request_id: "mcp-v1".to_string(),
            raw_json: v1_json.to_string(),
            allow_network: false,
            package_id: Some("my-mcp".to_string()),
            pin_versions: BTreeMap::new(),
        })
        .unwrap();
    assert!(first.success, "{}", first.message);
    assert_eq!(first.packages.len(), 1);
    let rev_v1 = first.packages[0].revision.clone();
    assert_eq!(first.packages[0].source_kind, "mcp_json");

    // 2. Bind the package `Active` (`ReadOnly`), then re-import a non-expanding tweak -> commits immediately.
    service
        .bind_for_root("my-mcp", RootBindingMode::Active, None)
        .unwrap();
    let v2_same_caps = r#"{
        "mcpServers": {
            "notes": { "command": "node", "args": ["server.js", "--v2"] }
        }
    }"#;
    let non_expanding = service
        .execute(PackageCommand::ImportMcpJson {
            request_id: "mcp-v2-same".to_string(),
            raw_json: v2_same_caps.to_string(),
            allow_network: false,
            package_id: Some("my-mcp".to_string()),
            pin_versions: BTreeMap::new(),
        })
        .unwrap();
    assert!(non_expanding.success, "{}", non_expanding.message);
    assert_eq!(non_expanding.action, "import_mcp_json");
    assert!(non_expanding.staged_reviews.is_empty());
    let rev_v2 = service.resolve("my-mcp").unwrap().revision;
    assert_ne!(rev_v2, rev_v1);

    // 3. Re-import widening capabilities (adding a 2nd MCP service AND enabling network) -> HELD!
    let v3_expanding = r#"{
        "mcpServers": {
            "notes": { "command": "node", "args": ["server.js", "--v3"] },
            "extra": { "command": "node", "args": ["extra.js"] }
        }
    }"#;
    let held = service
        .execute(PackageCommand::ImportMcpJson {
            request_id: "mcp-v3-expand".to_string(),
            raw_json: v3_expanding.to_string(),
            allow_network: true,
            package_id: Some("my-mcp".to_string()),
            pin_versions: BTreeMap::new(),
        })
        .unwrap();
    assert!(held.success, "{}", held.message);
    assert_eq!(held.action, "upgrade_held");
    assert!(held.packages.is_empty());
    assert_eq!(held.staged_reviews.len(), 1);
    let review = held.staged_review.expect("staged_review populated");
    assert_eq!(review.package_id, "my-mcp");
    let diff = review.capability_diff.as_ref().expect("capability_diff");
    assert!(diff.expands_authority);
    assert!(diff.network_enabled);
    assert!(diff.added_mounts.iter().any(|m| m.contains("extra")));

    // Installed revision and Active binding remain untouched until explicit approval.
    assert_eq!(service.resolve("my-mcp").unwrap().revision, rev_v2);
    assert!(service.pending_upgrade_for("my-mcp").is_some());
    assert_eq!(
        service.root_binding("my-mcp").unwrap().unwrap().mode,
        RootBindingMode::Active
    );

    // 4. Explicit approval commits the expanded MCP revision and preserves `source_kind == "mcp_json"`.
    let approved = service
        .execute_item_command(
            "my-mcp",
            PackageItemCommand::ApproveUpgrade {
                request_id: Some("mcp-v3-approve".to_string()),
                staged_id: Some(review.staged_id),
                expected_tree_sha256: Some(review.tree_sha256),
            },
        )
        .unwrap();
    assert!(approved.success, "{}", approved.message);
    let final_rec = service.resolve("my-mcp").unwrap();
    assert_ne!(final_rec.revision, rev_v2);
    assert_eq!(final_rec.source_kind, "mcp_json");
    assert_eq!(final_rec.facets.services.len(), 2);
    assert!(service.pending_upgrade_for("my-mcp").is_none());
    assert_eq!(
        service.root_binding("my-mcp").unwrap().unwrap().mode,
        RootBindingMode::Active
    );
}
