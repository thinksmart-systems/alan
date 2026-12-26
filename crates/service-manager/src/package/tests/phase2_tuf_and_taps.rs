//! Phase 2 security & behavior tests: Ed25519 TUF verification (role separation, expiry,
//! anti-rollback, freeze defense, key rotation/revocation, attestation digests), TOFU
//! approval, anti-typosquatting, and `/mnt/package/taps/<tap>/*` projection.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use alan_ap::InProcessTransport;
use alan_shell::Shell;
use anyhow::{Result, bail};
use chrono::{Duration, Utc};
use sha2::{Digest, Sha256};

use super::*;
use crate::package::tuf::{
    TapAttestationRef, TapTargetEntry, TufKeyPair, TufMetaFileRef, TufRoleAuth, TufRootMetadata,
    TufRootRoles, TufSnapshotMetadata, TufTargetsMetadata, TufTimestampMetadata, root_fingerprint,
    sign_envelope,
};

#[derive(Debug, Default)]
pub(super) struct MockRemoteFixture {
    bytes: Mutex<BTreeMap<String, Vec<u8>>>,
    snapshots: Mutex<BTreeMap<String, PackageSnapshot>>,
}

impl MockRemoteFixture {
    pub(super) fn put_bytes(&self, url: impl Into<String>, data: Vec<u8>) {
        self.bytes.lock().unwrap().insert(url.into(), data);
    }

    pub(super) fn put_snapshot(&self, url: impl Into<String>, snapshot: PackageSnapshot) {
        self.snapshots.lock().unwrap().insert(url.into(), snapshot);
    }
}

impl RemoteFetcher for MockRemoteFixture {
    fn fetch_bytes(
        &self,
        url: &str,
        allowed_origin: &str,
        limits: &RemoteFetchLimits,
    ) -> Result<Vec<u8>> {
        assert!(
            url.starts_with(allowed_origin),
            "fetch_bytes escaped allowed_origin `{allowed_origin}`: `{url}`"
        );
        let guard = self.bytes.lock().unwrap();
        let data = guard
            .get(url)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("mock 404 for {url}"))?;
        if data.len() > limits.max_bytes {
            bail!("mock payload exceeds max_bytes");
        }
        Ok(data)
    }

    fn fetch_package_snapshot(
        &self,
        artifact_url: &str,
        allowed_origin: &str,
        _expected_commit: Option<&str>,
        _limits: &RemoteFetchLimits,
    ) -> Result<PackageSnapshot> {
        assert!(
            artifact_url.starts_with(allowed_origin),
            "fetch_package_snapshot escaped allowed_origin `{allowed_origin}`: `{artifact_url}`"
        );
        let guard = self.snapshots.lock().unwrap();
        guard
            .get(artifact_url)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("mock 404 snapshot for {artifact_url}"))
    }
}

pub(super) struct SignedTapHarness {
    pub(super) base_url: String,
    pub(super) root_kp: TufKeyPair,
    pub(super) ts_kp: TufKeyPair,
    pub(super) snap_kp: TufKeyPair,
    pub(super) targets_kp: TufKeyPair,
    pub(super) root_version: u64,
    pub(super) root_json: Vec<u8>,
    pub(super) root_fp: String,
}

impl SignedTapHarness {
    pub(super) fn new(base_url: &str, seed_prefix: u8) -> Self {
        let root_kp = TufKeyPair::from_seed([seed_prefix; 32]);
        let ts_kp = TufKeyPair::from_seed([seed_prefix.wrapping_add(1); 32]);
        let snap_kp = TufKeyPair::from_seed([seed_prefix.wrapping_add(2); 32]);
        let targets_kp = TufKeyPair::from_seed([seed_prefix.wrapping_add(3); 32]);
        let root_meta = build_root_meta(1, &root_kp, &ts_kp, &snap_kp, &targets_kp);
        let root_fp = root_fingerprint(&root_meta);
        let root_json = sign_envelope(&root_meta, &[&root_kp]).unwrap();
        Self {
            base_url: base_url.to_string(),
            root_kp,
            ts_kp,
            snap_kp,
            targets_kp,
            root_version: 1,
            root_json,
            root_fp,
        }
    }

    pub(super) fn publish(
        &self,
        fixture: &MockRemoteFixture,
        version: u64,
        ts_expires: chrono::DateTime<Utc>,
        packages: BTreeMap<String, TapTargetEntry>,
    ) {
        let far_future = Utc::now() + Duration::days(30);
        let targets_meta = TufTargetsMetadata {
            role_type: "targets".to_string(),
            spec_version: "1.0".to_string(),
            version,
            expires: far_future,
            packages,
        };
        let targets_json = sign_envelope(&targets_meta, &[&self.targets_kp]).unwrap();
        let snap_meta = TufSnapshotMetadata {
            role_type: "snapshot".to_string(),
            spec_version: "1.0".to_string(),
            version,
            expires: far_future,
            targets: TufMetaFileRef {
                version,
                sha256: hex::encode(Sha256::digest(&targets_json)),
                length: targets_json.len(),
            },
        };
        let snap_json = sign_envelope(&snap_meta, &[&self.snap_kp]).unwrap();
        let ts_meta = TufTimestampMetadata {
            role_type: "timestamp".to_string(),
            spec_version: "1.0".to_string(),
            version,
            expires: ts_expires,
            snapshot: TufMetaFileRef {
                version,
                sha256: hex::encode(Sha256::digest(&snap_json)),
                length: snap_json.len(),
            },
        };
        let ts_json = sign_envelope(&ts_meta, &[&self.ts_kp]).unwrap();

        fixture.put_bytes(
            format!("{}/root.json", self.base_url),
            self.root_json.clone(),
        );
        fixture.put_bytes(
            format!("{}/{}.root.json", self.base_url, self.root_version),
            self.root_json.clone(),
        );
        fixture.put_bytes(format!("{}/timestamp.json", self.base_url), ts_json);
        fixture.put_bytes(format!("{}/snapshot.json", self.base_url), snap_json);
        fixture.put_bytes(format!("{}/targets.json", self.base_url), targets_json);
    }
}

fn build_root_meta(
    version: u64,
    root_kp: &TufKeyPair,
    ts_kp: &TufKeyPair,
    snap_kp: &TufKeyPair,
    targets_kp: &TufKeyPair,
) -> TufRootMetadata {
    let mut keys = BTreeMap::new();
    for kp in [root_kp, ts_kp, snap_kp, targets_kp] {
        keys.insert(kp.keyid(), kp.public_key_descriptor());
    }
    TufRootMetadata {
        role_type: "root".to_string(),
        spec_version: "1.0".to_string(),
        version,
        expires: Utc::now() + Duration::days(365),
        keys,
        roles: TufRootRoles {
            root: TufRoleAuth {
                keyids: vec![root_kp.keyid()],
                threshold: 1,
            },
            timestamp: TufRoleAuth {
                keyids: vec![ts_kp.keyid()],
                threshold: 1,
            },
            snapshot: TufRoleAuth {
                keyids: vec![snap_kp.keyid()],
                threshold: 1,
            },
            targets: TufRoleAuth {
                keyids: vec![targets_kp.keyid()],
                threshold: 1,
            },
        },
    }
}

pub(super) fn simple_v2_manual_snapshot(name: &str, version: &str, body: &str) -> PackageSnapshot {
    PackageSnapshot {
        source_name: name.to_string(),
        entries: vec![
            PackageSnapshotEntry {
                path: "alan-package.toml".to_string(),
                bytes: format!(
                    "schema_version = 2\nversion = \"{version}\"\ndescription = \"{name} docs\"\n\n[manuals]\npaths = [\"SKILL.md\"]\n"
                )
                .into_bytes(),
                executable: false,
            },
            PackageSnapshotEntry {
                path: "SKILL.md".to_string(),
                bytes: format!("---\nname: {name}\ndescription: {name} manual.\n---\n\n{body}\n")
                    .into_bytes(),
                executable: false,
            },
        ],
    }
}

pub(super) fn make_target(
    base_url: &str,
    id: &str,
    version: &str,
    snapshot: &PackageSnapshot,
    attestation: Option<TapAttestationRef>,
) -> TapTargetEntry {
    TapTargetEntry {
        id: id.to_string(),
        version: version.to_string(),
        description: Some(format!("{id} release {version}")),
        commit: "a".repeat(40),
        artifact_url: format!("{base_url}/artifacts/{id}-{version}.pkg"),
        tree_sha256: compute_package_tree_sha256(snapshot).unwrap(),
        facets: vec!["manuals".to_string()],
        network_domains: Vec::new(),
        attestation,
    }
}

#[tokio::test]
async fn tuf_tofu_approval_and_taps_fs_projection_work_end_to_end() {
    let fixture = Arc::new(MockRemoteFixture::default());
    let tap = SignedTapHarness::new("https://taps.acme.example/acme", 10);
    let snap = simple_v2_manual_snapshot("notes", "1.0.0", "Take clear notes.");
    let target = make_target(&tap.base_url, "notes", "1.0.0", &snap, None);
    fixture.put_snapshot(&target.artifact_url, snap);
    tap.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("notes".to_string(), target)]),
    );

    let service = PackageService::ephemeral()
        .unwrap()
        .with_remote_fetcher(fixture.clone());
    let shell = Shell::new(InProcessTransport::new(service.file_server()));

    // 1. Adding a third-party Tap without confirm_fingerprint parks it in pending TOFU with EMPTY index.
    let res = service
        .execute(PackageCommand::TapAdd {
            request_id: "add-acme-tofu".to_string(),
            alias: "acme".to_string(),
            url: tap.base_url.clone(),
            confirm_fingerprint: None,
        })
        .unwrap();
    assert!(res.success, "{}", res.message);
    assert_eq!(res.action, "tap_tofu_required");
    let meta = res.tap_meta.unwrap();
    assert!(!meta.trusted && meta.pending_tofu);
    assert_eq!(meta.root_fingerprint, tap.root_fp);

    let fs_index: TapIndexDoc =
        serde_json::from_slice(&shell.cat("/taps/acme/index.json").await.unwrap()).unwrap();
    assert!(
        fs_index.packages.is_empty(),
        "untrusted TOFU tap must not expose packages in index.json"
    );

    // Installing from untrusted tap fails closed.
    let blocked = service
        .execute(PackageCommand::InstallRemote {
            request_id: "inst-untrusted".to_string(),
            package_ref: "acme/notes".to_string(),
            expected_tree_sha256: None,
        })
        .unwrap();
    assert!(!blocked.success);
    assert!(blocked.message.contains("TOFU"));

    // Wrong TOFU fingerprint fails closed.
    let wrong_fp = service
        .execute(PackageCommand::ApproveTapTofu {
            request_id: "tofu-bad".to_string(),
            alias: "acme".to_string(),
            expected_fingerprint: "sha256:deadbeef".to_string(),
        })
        .unwrap();
    assert!(!wrong_fp.success);

    // Exact TOFU fingerprint unlocks the tap and exposes `/taps/acme/{meta.json,index.json,status}`.
    let ok_fp = service
        .execute(PackageCommand::ApproveTapTofu {
            request_id: "tofu-ok".to_string(),
            alias: "acme".to_string(),
            expected_fingerprint: tap.root_fp.clone(),
        })
        .unwrap();
    assert!(ok_fp.success, "{}", ok_fp.message);

    let fs_taps = shell.ls("/taps").await.unwrap();
    assert_eq!(fs_taps, vec!["acme", "alan-official"]);
    let fs_meta: TapMetaDoc =
        serde_json::from_slice(&shell.cat("/taps/acme/meta.json").await.unwrap()).unwrap();
    assert!(fs_meta.trusted && !fs_meta.pending_tofu);
    let fs_status: TapStatusDoc =
        serde_json::from_slice(&shell.cat("/taps/acme/status").await.unwrap()).unwrap();
    assert_eq!(fs_status.package_count, 1);
    let fs_index_trusted: TapIndexDoc =
        serde_json::from_slice(&shell.cat("/taps/acme/index.json").await.unwrap()).unwrap();
    assert_eq!(fs_index_trusted.packages.len(), 1);
    assert_eq!(fs_index_trusted.packages[0].package_ref, "acme/notes");

    // Search returns exact qualified TapSearchHit.
    let search = service
        .execute(PackageCommand::Search {
            request_id: "search-1".to_string(),
            query: "notes".to_string(),
            tap: None,
        })
        .unwrap();
    assert!(search.success);
    assert_eq!(search.search_results.len(), 1);
    assert_eq!(search.search_results[0].package_ref, "acme/notes");
    assert_eq!(search.search_results[0].installed_id, "acme-notes");
}

#[test]
fn tuf_rejects_forged_signatures_expired_timestamp_rollback_and_honors_root_rotation() {
    let fixture = Arc::new(MockRemoteFixture::default());
    let mut tap = SignedTapHarness::new("https://taps.sec.example/sec", 30);
    let snap = simple_v2_manual_snapshot("alpha", "1.0.0", "v1");
    let target = make_target(&tap.base_url, "alpha", "1.0.0", &snap, None);
    fixture.put_snapshot(&target.artifact_url, snap);
    tap.publish(
        &fixture,
        2,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("alpha".to_string(), target.clone())]),
    );

    let service = PackageService::ephemeral()
        .unwrap()
        .with_remote_fetcher(fixture.clone());

    let added = service
        .execute(PackageCommand::TapAdd {
            request_id: "sec-add".to_string(),
            alias: "sec".to_string(),
            url: tap.base_url.clone(),
            confirm_fingerprint: Some(tap.root_fp.clone()),
        })
        .unwrap();
    assert!(added.success, "{}", added.message);

    // 1. Tampered `targets.json` fails closed without corrupting verified v2 state.
    fixture.put_bytes(
        format!("{}/targets.json", tap.base_url),
        b"{\"signatures\":[],\"signed\":{\"_type\":\"targets\",\"spec_version\":\"1.0\",\"version\":3,\"expires\":\"2035-01-01T00:00:00Z\",\"packages\":{}}}".to_vec(),
    );
    let tampered = service
        .execute(PackageCommand::TapSync {
            request_id: "sync-tampered".to_string(),
            alias: Some("sec".to_string()),
        })
        .unwrap();
    assert!(!tampered.success);
    assert_eq!(service.tap_meta("sec").unwrap().targets_version, 2);

    // 2. Expired `timestamp.json` (freeze attack) fails closed.
    tap.publish(
        &fixture,
        3,
        Utc::now() - Duration::minutes(5),
        BTreeMap::from([("alpha".to_string(), target.clone())]),
    );
    let expired = service
        .execute(PackageCommand::TapSync {
            request_id: "sync-expired".to_string(),
            alias: Some("sec".to_string()),
        })
        .unwrap();
    assert!(!expired.success);
    assert!(expired.message.contains("expired"), "{}", expired.message);

    // 3. Rolled-back metadata version (v1 < v2) fails closed.
    tap.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("alpha".to_string(), target.clone())]),
    );
    let rollback = service
        .execute(PackageCommand::TapSync {
            request_id: "sync-rollback".to_string(),
            alias: Some("sec".to_string()),
        })
        .unwrap();
    assert!(!rollback.success);
    assert!(
        rollback.message.contains("rollback"),
        "{}",
        rollback.message
    );

    // 4. Root rotation v1 -> v2 revoking old targets key & introducing new targets key!
    let old_targets_kp = tap.targets_kp.clone();
    let new_root_kp = TufKeyPair::from_seed([88u8; 32]);
    let new_targets_kp = TufKeyPair::from_seed([89u8; 32]);
    let rotated_root_meta =
        build_root_meta(2, &new_root_kp, &tap.ts_kp, &tap.snap_kp, &new_targets_kp);
    let rotated_root_json =
        sign_envelope(&rotated_root_meta, &[&tap.root_kp, &new_root_kp]).unwrap();
    tap.root_kp = new_root_kp;
    tap.targets_kp = new_targets_kp;
    tap.root_version = 2;
    tap.root_json = rotated_root_json;

    // Publish v3 signed by the REVOKED old targets key -> MUST FAIL CLOSED!
    let bad_targets_meta = TufTargetsMetadata {
        role_type: "targets".to_string(),
        spec_version: "1.0".to_string(),
        version: 3,
        expires: Utc::now() + Duration::days(30),
        packages: BTreeMap::from([("alpha".to_string(), target.clone())]),
    };
    let bad_targets_json = sign_envelope(&bad_targets_meta, &[&old_targets_kp]).unwrap();
    tap.publish(
        &fixture,
        3,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("alpha".to_string(), target.clone())]),
    );
    // Re-sign snapshot + timestamp pointing to the revoked-key targets.json.
    let bad_snap = TufSnapshotMetadata {
        role_type: "snapshot".to_string(),
        spec_version: "1.0".to_string(),
        version: 3,
        expires: Utc::now() + Duration::days(30),
        targets: TufMetaFileRef {
            version: 3,
            sha256: hex::encode(Sha256::digest(&bad_targets_json)),
            length: bad_targets_json.len(),
        },
    };
    let bad_snap_json = sign_envelope(&bad_snap, &[&tap.snap_kp]).unwrap();
    let bad_ts = TufTimestampMetadata {
        role_type: "timestamp".to_string(),
        spec_version: "1.0".to_string(),
        version: 3,
        expires: Utc::now() + Duration::hours(12),
        snapshot: TufMetaFileRef {
            version: 3,
            sha256: hex::encode(Sha256::digest(&bad_snap_json)),
            length: bad_snap_json.len(),
        },
    };
    let bad_ts_json = sign_envelope(&bad_ts, &[&tap.ts_kp]).unwrap();
    fixture.put_bytes(format!("{}/targets.json", tap.base_url), bad_targets_json);
    fixture.put_bytes(format!("{}/snapshot.json", tap.base_url), bad_snap_json);
    fixture.put_bytes(format!("{}/timestamp.json", tap.base_url), bad_ts_json);

    let revoked_res = service
        .execute(PackageCommand::TapSync {
            request_id: "sync-revoked-key".to_string(),
            alias: Some("sec".to_string()),
        })
        .unwrap();
    assert!(!revoked_res.success);

    // Now publish v3 signed by the rotated NEW targets key -> MUST SUCCEED!
    tap.publish(
        &fixture,
        3,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("alpha".to_string(), target)]),
    );
    let rotated_ok = service
        .execute(PackageCommand::TapSync {
            request_id: "sync-rotated-ok".to_string(),
            alias: Some("sec".to_string()),
        })
        .unwrap();
    assert!(rotated_ok.success, "{}", rotated_ok.message);
    assert_eq!(service.tap_meta("sec").unwrap().root_version, 2);
    assert_eq!(service.tap_meta("sec").unwrap().targets_version, 3);

    // 5. Bounded root-rotation chain DoS guard: `root.json` claiming version `u64::MAX` fails
    // BEFORE fetching any `{v}.root.json` step files!
    let huge_root_meta = build_root_meta(
        u64::MAX,
        &tap.root_kp,
        &tap.ts_kp,
        &tap.snap_kp,
        &tap.targets_kp,
    );
    let huge_root_json = sign_envelope(&huge_root_meta, &[&tap.root_kp]).unwrap();
    fixture.put_bytes(format!("{}/root.json", tap.base_url), huge_root_json);
    let dos_res = service
        .execute(PackageCommand::TapSync {
            request_id: "sync-huge-root-dos".to_string(),
            alias: Some("sec".to_string()),
        })
        .unwrap();
    assert!(!dos_res.success);
    assert!(
        dos_res.message.contains("exceeds maximum length"),
        "expected MAX_ROOT_CHAIN_STEPS DoS guard, got: {}",
        dos_res.message
    );
}

#[test]
fn anti_typosquatting_blocks_unqualified_third_party_official_shadowing_and_cross_tap_collisions() {
    let fixture = Arc::new(MockRemoteFixture::default());
    let official = SignedTapHarness::new("https://taps.alan.example/official", 50);
    let third = SignedTapHarness::new("https://taps.third.example/github", 60);
    let foo = SignedTapHarness::new("https://taps.foo.example/foo", 70);
    let foo_bar = SignedTapHarness::new("https://taps.foobar.example/foo-bar", 80);

    let official_snap = simple_v2_manual_snapshot("github-fileserver", "1.0.0", "Official.");
    let official_target = make_target(
        &official.base_url,
        "github-fileserver",
        "1.0.0",
        &official_snap,
        None,
    );
    fixture.put_snapshot(&official_target.artifact_url, official_snap);
    official.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("github-fileserver".to_string(), official_target)]),
    );

    // Third-party tap `github` publishes `fileserver` -> installed_id `github-fileserver` (shadow attempt!).
    let shadow_snap = simple_v2_manual_snapshot("fileserver", "1.0.0", "Shadow attempt.");
    let shadow_target = make_target(&third.base_url, "fileserver", "1.0.0", &shadow_snap, None);
    fixture.put_snapshot(&shadow_target.artifact_url, shadow_snap);
    let unique_snap = simple_v2_manual_snapshot("exclusive", "1.0.0", "Third-party only.");
    let unique_target = make_target(&third.base_url, "exclusive", "1.0.0", &unique_snap, None);
    fixture.put_snapshot(&unique_target.artifact_url, unique_snap);
    third.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([
            ("fileserver".to_string(), shadow_target),
            ("exclusive".to_string(), unique_target),
        ]),
    );

    // Cross-tap ambiguity: `foo/bar-baz` vs `foo-bar/baz` both map to `foo-bar-baz`.
    let snap_a = simple_v2_manual_snapshot("bar-baz", "1.0.0", "From foo.");
    let targ_a = make_target(&foo.base_url, "bar-baz", "1.0.0", &snap_a, None);
    fixture.put_snapshot(&targ_a.artifact_url, snap_a);
    foo.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("bar-baz".to_string(), targ_a)]),
    );

    let snap_b = simple_v2_manual_snapshot("baz", "1.0.0", "From foo-bar.");
    let targ_b = make_target(&foo_bar.base_url, "baz", "1.0.0", &snap_b, None);
    fixture.put_snapshot(&targ_b.artifact_url, snap_b);
    foo_bar.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("baz".to_string(), targ_b)]),
    );

    let service = PackageService::ephemeral()
        .unwrap()
        .with_remote_fetcher(fixture);
    service
        .with_official_tap_override(&official.base_url, official.root_json.clone())
        .unwrap();
    service
        .execute(PackageCommand::TapSync {
            request_id: "sync-off".to_string(),
            alias: Some(OFFICIAL_TAP_ALIAS.to_string()),
        })
        .unwrap();

    for (alias, harness) in [("github", &third), ("foo", &foo), ("foo-bar", &foo_bar)] {
        let added = service
            .execute(PackageCommand::TapAdd {
                request_id: format!("add-{alias}"),
                alias: alias.to_string(),
                url: harness.base_url.clone(),
                confirm_fingerprint: Some(harness.root_fp.clone()),
            })
            .unwrap();
        assert!(added.success, "{alias}: {}", added.message);
    }

    // 1. Raw unsigned URLs fail closed.
    assert!(parse_package_ref("https://evil.example/pkg.tar.gz").is_err());
    assert!(parse_package_ref("git://evil.example/repo.git").is_err());

    // 2. Unqualified `exclusive` resolves ONLY in `alan-official` (fails closed, never picks `github/exclusive`).
    let unqual = service
        .execute(PackageCommand::InstallRemote {
            request_id: "unqual-fail".to_string(),
            package_ref: "exclusive".to_string(),
            expected_tree_sha256: None,
        })
        .unwrap();
    assert!(!unqual.success);

    // 3. Third-party `github/fileserver` cannot shadow `alan-official`'s `github-fileserver`!
    let shadow = service
        .execute(PackageCommand::InstallRemote {
            request_id: "shadow-fail".to_string(),
            package_ref: "github/fileserver".to_string(),
            expected_tree_sha256: None,
        })
        .unwrap();
    assert!(!shadow.success);
    assert!(
        shadow.message.contains("shadow"),
        "expected anti-shadowing error, got: {}",
        shadow.message
    );

    // 4. Cross-tap collision: installing `foo/bar-baz` succeeds, then `foo-bar/baz` fails closed!
    let first = service
        .execute(PackageCommand::InstallRemote {
            request_id: "inst-foo".to_string(),
            package_ref: "foo/bar-baz".to_string(),
            expected_tree_sha256: None,
        })
        .unwrap();
    assert!(first.success, "{}", first.message);
    let collide = service
        .execute(PackageCommand::InstallRemote {
            request_id: "inst-foobar-collide".to_string(),
            package_ref: "foo-bar/baz".to_string(),
            expected_tree_sha256: None,
        })
        .unwrap();
    assert!(!collide.success);
    assert!(
        collide.message.contains("collides"),
        "expected collision error, got: {}",
        collide.message
    );

    // 5. Removing `alan-official` fails closed.
    let rm_off = service
        .execute(PackageCommand::TapRemove {
            request_id: "rm-official".to_string(),
            alias: OFFICIAL_TAP_ALIAS.to_string(),
        })
        .unwrap();
    assert!(!rm_off.success);
}

#[test]
fn attestation_digest_mismatch_fails_closed() {
    let fixture = Arc::new(MockRemoteFixture::default());
    let tap = SignedTapHarness::new("https://taps.att.example/att", 90);
    let snap = simple_v2_manual_snapshot("verified-pkg", "1.0.0", "Body.");
    let att_bytes = b"{\"predicateType\":\"https://slsa.dev/provenance/v1\"}".to_vec();
    let att_url = format!("{}/attestations/verified-pkg.json", tap.base_url);
    let att_ref = TapAttestationRef {
        digest: hex::encode(Sha256::digest(&att_bytes)),
        url: Some(att_url.clone()),
        predicate_type: Some("https://slsa.dev/provenance/v1".to_string()),
    };
    let target = make_target(&tap.base_url, "verified-pkg", "1.0.0", &snap, Some(att_ref));
    fixture.put_snapshot(&target.artifact_url, snap);
    fixture.put_bytes(&att_url, b"TAMPERED_ATTESTATION".to_vec());
    tap.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("verified-pkg".to_string(), target)]),
    );

    let service = PackageService::ephemeral()
        .unwrap()
        .with_remote_fetcher(fixture.clone());
    service
        .execute(PackageCommand::TapAdd {
            request_id: "att-tap".to_string(),
            alias: "att".to_string(),
            url: tap.base_url.clone(),
            confirm_fingerprint: Some(tap.root_fp),
        })
        .unwrap();

    // Tampered attestation fails closed.
    let bad = service
        .execute(PackageCommand::InstallRemote {
            request_id: "att-fail".to_string(),
            package_ref: "att/verified-pkg".to_string(),
            expected_tree_sha256: None,
        })
        .unwrap();
    assert!(!bad.success);
    assert!(bad.message.contains("attestation"), "{}", bad.message);

    // Valid attestation succeeds and records attestation digest in provenance & q.lock.
    fixture.put_bytes(&att_url, att_bytes);
    let ok = service
        .execute(PackageCommand::InstallRemote {
            request_id: "att-ok".to_string(),
            package_ref: "att/verified-pkg".to_string(),
            expected_tree_sha256: None,
        })
        .unwrap();
    assert!(ok.success, "{}", ok.message);
    let prov = service.package_provenance_doc("att-verified-pkg").unwrap();
    assert!(prov.attestation.is_some());
    assert!(prov.signer_key_id.is_some());
}

#[test]
fn concurrent_package_services_preserve_tap_add_tofu_sync_and_remove_across_processes() {
    let fixture = Arc::new(MockRemoteFixture::default());
    let tap_a = SignedTapHarness::new("https://tap-a.example/registry", 81);
    let tap_b = SignedTapHarness::new("https://tap-b.example/registry", 82);

    let snap_a1 = simple_v2_manual_snapshot("alpha", "1.0.0", "v1");
    let target_a1 = make_target(&tap_a.base_url, "alpha", "1.0.0", &snap_a1, None);
    fixture.put_snapshot(&target_a1.artifact_url, snap_a1);
    tap_a.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("alpha".to_string(), target_a1)]),
    );

    let snap_b1 = simple_v2_manual_snapshot("beta", "1.0.0", "v1");
    let target_b1 = make_target(&tap_b.base_url, "beta", "1.0.0", &snap_b1, None);
    fixture.put_snapshot(&target_b1.artifact_url, snap_b1);
    tap_b.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("beta".to_string(), target_b1)]),
    );

    let temp = tempfile::tempdir().unwrap();
    let store_root = temp.path().join("system/services/packages");
    let svc_a = PackageService::open(store_root.clone())
        .unwrap()
        .with_remote_fetcher(fixture.clone());
    let svc_b = PackageService::open(store_root.clone())
        .unwrap()
        .with_remote_fetcher(fixture.clone());

    // 1. svc_a registers tap-a; svc_b (holding a stale cache) registers tap-b awaiting TOFU.
    let add_a = svc_a
        .execute(PackageCommand::TapAdd {
            request_id: "add-a".to_string(),
            alias: "tap-a".to_string(),
            url: tap_a.base_url.clone(),
            confirm_fingerprint: Some(tap_a.root_fp.clone()),
        })
        .unwrap();
    assert!(add_a.success, "{}", add_a.message);

    let add_b = svc_b
        .execute(PackageCommand::TapAdd {
            request_id: "add-b".to_string(),
            alias: "tap-b".to_string(),
            url: tap_b.base_url.clone(),
            confirm_fingerprint: None,
        })
        .unwrap();
    assert!(add_b.success, "{}", add_b.message);

    // Neither instance lost the other's Tap.
    assert!(svc_a.tap_meta("tap-a").is_ok());
    assert!(svc_a.tap_meta("tap-b").is_ok());
    assert!(svc_b.tap_meta("tap-a").is_ok());
    assert!(svc_b.tap_meta("tap-b").is_ok());

    // 2. svc_a approves TOFU for tap-b (originally added by svc_b) without clobbering tap-a.
    let approve_b = svc_a
        .execute(PackageCommand::ApproveTapTofu {
            request_id: "approve-b".to_string(),
            alias: "tap-b".to_string(),
            expected_fingerprint: tap_b.root_fp,
        })
        .unwrap();
    assert!(approve_b.success, "{}", approve_b.message);
    assert!(svc_b.tap_meta("tap-b").unwrap().trusted);
    assert!(svc_b.tap_meta("tap-a").unwrap().trusted);

    // 3. tap-a advances to v2; svc_b syncs tap-a, preserving tap-b and updating svc_a's view.
    let snap_a2 = simple_v2_manual_snapshot("alpha", "2.0.0", "v2");
    let target_a2 = make_target(&tap_a.base_url, "alpha", "2.0.0", &snap_a2, None);
    fixture.put_snapshot(&target_a2.artifact_url, snap_a2);
    tap_a.publish(
        &fixture,
        2,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("alpha".to_string(), target_a2)]),
    );
    let sync_a = svc_b
        .execute(PackageCommand::TapSync {
            request_id: "sync-a".to_string(),
            alias: Some("tap-a".to_string()),
        })
        .unwrap();
    assert!(sync_a.success, "{}", sync_a.message);
    assert_eq!(svc_a.tap_meta("tap-a").unwrap().targets_version, 2);
    assert!(svc_a.tap_meta("tap-b").unwrap().trusted);

    // 4. svc_a removes tap-b without clobbering svc_b's synced tap-a v2.
    let rm_b = svc_a
        .execute(PackageCommand::TapRemove {
            request_id: "rm-b".to_string(),
            alias: "tap-b".to_string(),
        })
        .unwrap();
    assert!(rm_b.success, "{}", rm_b.message);
    assert!(svc_b.tap_meta("tap-b").is_err());
    assert_eq!(svc_b.tap_meta("tap-a").unwrap().targets_version, 2);

    // 5. Fresh reopen confirms durable taps.json matches final merged state.
    let reopened = PackageService::open(store_root).unwrap();
    assert!(reopened.tap_meta("tap-b").is_err());
    assert_eq!(reopened.tap_meta("tap-a").unwrap().targets_version, 2);
}

#[test]
fn expired_cached_tap_metadata_blocks_stage_install_upgrade_and_sync_locked_until_resynced() {
    let dir = tempfile::tempdir().unwrap();
    let store_root = dir.path().join("packages");
    let tap = SignedTapHarness::new("https://tap.expiry.example", 77);
    let fixture = Arc::new(MockRemoteFixture::default());

    let snap_a1 = simple_v2_manual_snapshot("alpha", "1.0.0", "alpha v1");
    let snap_b1 = simple_v2_manual_snapshot("beta", "1.0.0", "beta v1");
    let target_a1 = make_target(&tap.base_url, "alpha", "1.0.0", &snap_a1, None);
    let target_b1 = make_target(&tap.base_url, "beta", "1.0.0", &snap_b1, None);
    fixture.put_snapshot(&target_a1.artifact_url, snap_a1);
    fixture.put_snapshot(&target_b1.artifact_url, snap_b1);
    tap.publish(
        &fixture,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([
            ("alpha".to_string(), target_a1),
            ("beta".to_string(), target_b1),
        ]),
    );

    let service = PackageService::open(store_root.clone())
        .unwrap()
        .with_remote_fetcher(fixture.clone());
    let add = service
        .execute(PackageCommand::TapAdd {
            request_id: "exp-add".into(),
            alias: "exptap".into(),
            url: tap.base_url,
            confirm_fingerprint: Some(tap.root_fp),
        })
        .unwrap();
    assert!(add.success, "{}", add.message);

    // Install `exptap/alpha` while metadata is fresh, then capture `q.lock` for sync_locked check.
    let inst_a = service
        .execute(PackageCommand::InstallRemote {
            request_id: "exp-inst-a".into(),
            package_ref: "exptap/alpha".into(),
            expected_tree_sha256: None,
        })
        .unwrap();
    assert!(inst_a.success, "{}", inst_a.message);
    let lock_with_a = service.lock_doc().unwrap();

    // Simulate time advancing past cached metadata expiry in durable `taps.json`.
    let taps_path = store_root.join("taps.json");
    let mut persisted: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&taps_path).unwrap()).unwrap();
    let expired_iso = (Utc::now() - Duration::minutes(5)).to_rfc3339();
    persisted["taps"]["exptap"]["expires_at"] = serde_json::json!(expired_iso);
    std::fs::write(&taps_path, serde_json::to_vec_pretty(&persisted).unwrap()).unwrap();

    // Reopen and verify stage_remote, install_remote, and upgrade_remote ALL fail closed on expiry.
    let reopened = PackageService::open(store_root)
        .unwrap()
        .with_remote_fetcher(fixture);
    for (label, cmd) in [
        (
            "stage_remote",
            PackageCommand::StageRemote {
                request_id: "exp-stage-b".into(),
                package_ref: "exptap/beta".into(),
                requested_by: crate::package::remote::StagedRequester::Operator,
            },
        ),
        (
            "install_remote",
            PackageCommand::InstallRemote {
                request_id: "exp-inst-b".into(),
                package_ref: "exptap/beta".into(),
                expected_tree_sha256: None,
            },
        ),
        (
            "upgrade_remote",
            PackageCommand::UpgradeRemote {
                request_id: "exp-upg-a".into(),
                package_ref: "exptap/alpha".into(),
            },
        ),
    ] {
        let res = reopened.execute(cmd).unwrap();
        assert!(
            !res.success,
            "{label} must fail closed on expired cached tap"
        );
        assert!(
            res.message.contains("expired") && res.message.contains("tap sync"),
            "{label}: {}",
            res.message
        );
    }

    // Uninstall alpha and verify `sync_locked` ALSO rejects fetching missing remote package from expired tap.
    let rm = reopened
        .execute(PackageCommand::Uninstall {
            request_id: "exp-rm-a".into(),
            package_id: "exptap-alpha".into(),
        })
        .unwrap();
    assert!(rm.success, "{}", rm.message);
    let sync_locked = reopened
        .execute(PackageCommand::SyncLocked {
            request_id: "exp-sync-locked".into(),
            lock_doc: Some(lock_with_a),
        })
        .unwrap();
    assert!(!sync_locked.success);
    assert!(
        sync_locked.message.contains("expired") && sync_locked.message.contains("tap sync"),
        "{}",
        sync_locked.message
    );

    // Refreshing signed metadata via `tap_sync` restores fresh expiry and unblocks installs.
    let synced = reopened
        .execute(PackageCommand::TapSync {
            request_id: "exp-resync".into(),
            alias: Some("exptap".into()),
        })
        .unwrap();
    assert!(synced.success, "{}", synced.message);
    let inst_b = reopened
        .execute(PackageCommand::InstallRemote {
            request_id: "exp-inst-b-ok".into(),
            package_ref: "exptap/beta".into(),
            expected_tree_sha256: None,
        })
        .unwrap();
    assert!(inst_b.success, "{}", inst_b.message);
}
