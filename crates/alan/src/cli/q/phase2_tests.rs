use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use alan_os_host::ConfinedRemoteFetcher;
use alan_service_manager::tuf::{
    TUF_SPEC_VERSION, TapTargetEntry, TufKeyPair, TufMetaFileRef, TufRoleAuth, TufRootMetadata,
    TufRootRoles, TufSnapshotMetadata, TufTargetsMetadata, TufTimestampMetadata, root_fingerprint,
    sign_envelope,
};
use alan_service_manager::{
    PackageService, PackageSnapshot, PackageSnapshotEntry, RootBindingMode,
    compute_package_tree_sha256,
};
use chrono::{Duration as ChronoDuration, Utc};
use sha2::{Digest, Sha256};

use super::*;

fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

type PublishPackageSpec<'a> = (
    &'a str,
    &'a str,
    &'a str,
    PackageSnapshot,
    Vec<&'a str>,
    Vec<&'a str>,
);

struct SignedTapFixture {
    port: u16,
    routes: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    root_kp: TufKeyPair,
    ts_kp: TufKeyPair,
    snap_kp: TufKeyPair,
    targets_kp: TufKeyPair,
    root_json: Vec<u8>,
    fingerprint: String,
    version_counter: u64,
}

impl SignedTapFixture {
    fn start(seed_salt: u8) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let routes = Arc::new(Mutex::new(HashMap::<String, Vec<u8>>::new()));
        let routes_srv = Arc::clone(&routes);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_srv = Arc::clone(&shutdown);

        let handle = thread::spawn(move || {
            for incoming in listener.incoming() {
                if shutdown_srv.load(Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = incoming else {
                    break;
                };
                if shutdown_srv.load(Ordering::Acquire) {
                    break;
                }
                let routes_srv = Arc::clone(&routes_srv);
                thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut buf = [0u8; 4096];
                    let Ok(n) = stream.read(&mut buf) else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let raw_path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let path = raw_path.split('?').next().unwrap_or(raw_path);
                    let body = routes_srv.lock().unwrap().get(path).cloned();
                    if let Some(body) = body {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&body);
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                });
            }
        });

        let root_kp = TufKeyPair::from_seed([seed_salt; 32]);
        let ts_kp = TufKeyPair::from_seed([seed_salt.wrapping_add(1); 32]);
        let snap_kp = TufKeyPair::from_seed([seed_salt.wrapping_add(2); 32]);
        let targets_kp = TufKeyPair::from_seed([seed_salt.wrapping_add(3); 32]);

        let mut keys = BTreeMap::new();
        for kp in [&root_kp, &ts_kp, &snap_kp, &targets_kp] {
            keys.insert(kp.keyid(), kp.public_key_descriptor());
        }
        let root_meta = TufRootMetadata {
            role_type: "root".to_string(),
            spec_version: TUF_SPEC_VERSION.to_string(),
            version: 1,
            expires: Utc::now() + ChronoDuration::days(30),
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
        };
        let fingerprint = root_fingerprint(&root_meta);
        let root_json = sign_envelope(&root_meta, &[&root_kp]).unwrap();
        routes
            .lock()
            .unwrap()
            .insert("/tap/root.json".to_string(), root_json.clone());

        Self {
            port,
            routes,
            shutdown,
            handle: Some(handle),
            root_kp,
            ts_kp,
            snap_kp,
            targets_kp,
            root_json,
            fingerprint,
            version_counter: 0,
        }
    }

    fn tap_url(&self) -> String {
        format!("http://127.0.0.1:{}/tap", self.port)
    }

    fn publish_packages(
        &mut self,
        packages: Vec<PublishPackageSpec<'_>>,
    ) -> BTreeMap<String, String> {
        self.version_counter += 1;
        let ver = self.version_counter;
        let expires = Utc::now() + ChronoDuration::days(7);
        let mut target_entries = BTreeMap::new();
        let mut tree_hashes = BTreeMap::new();

        let mut routes = self.routes.lock().unwrap();
        for (id, version, desc, snapshot, facets, domains) in packages {
            let tree_sha256 = compute_package_tree_sha256(&snapshot).unwrap();
            let artifact_path = format!("/tap/artifacts/{id}-{version}.json");
            let artifact_bytes = serde_json::to_vec(&snapshot).unwrap();
            let commit = sha256_hex(&artifact_bytes)[..40].to_string();
            routes.insert(artifact_path.clone(), artifact_bytes);
            target_entries.insert(
                id.to_string(),
                TapTargetEntry {
                    id: id.to_string(),
                    version: version.to_string(),
                    description: Some(desc.to_string()),
                    commit,
                    artifact_url: format!("http://127.0.0.1:{}{artifact_path}", self.port),
                    tree_sha256: tree_sha256.clone(),
                    facets: facets.into_iter().map(str::to_string).collect(),
                    network_domains: domains.into_iter().map(str::to_string).collect(),
                    attestation: None,
                },
            );
            tree_hashes.insert(id.to_string(), tree_sha256);
        }

        let targets_meta = TufTargetsMetadata {
            role_type: "targets".to_string(),
            spec_version: TUF_SPEC_VERSION.to_string(),
            version: ver,
            expires,
            packages: target_entries,
        };
        let targets_json = sign_envelope(&targets_meta, &[&self.targets_kp]).unwrap();
        let snapshot_meta = TufSnapshotMetadata {
            role_type: "snapshot".to_string(),
            spec_version: TUF_SPEC_VERSION.to_string(),
            version: ver,
            expires,
            targets: TufMetaFileRef {
                version: ver,
                sha256: sha256_hex(&targets_json),
                length: targets_json.len(),
            },
        };
        let snapshot_json = sign_envelope(&snapshot_meta, &[&self.snap_kp]).unwrap();
        let timestamp_meta = TufTimestampMetadata {
            role_type: "timestamp".to_string(),
            spec_version: TUF_SPEC_VERSION.to_string(),
            version: ver,
            expires,
            snapshot: TufMetaFileRef {
                version: ver,
                sha256: sha256_hex(&snapshot_json),
                length: snapshot_json.len(),
            },
        };
        let timestamp_json = sign_envelope(&timestamp_meta, &[&self.ts_kp]).unwrap();

        routes.insert("/tap/root.json".to_string(), self.root_json.clone());
        routes.insert("/tap/targets.json".to_string(), targets_json);
        routes.insert("/tap/snapshot.json".to_string(), snapshot_json);
        routes.insert("/tap/timestamp.json".to_string(), timestamp_json);
        let _ = &self.root_kp;
        tree_hashes
    }

    fn overwrite_artifact(&self, id: &str, version: &str, snapshot: &PackageSnapshot) {
        let artifact_path = format!("/tap/artifacts/{id}-{version}.json");
        self.routes
            .lock()
            .unwrap()
            .insert(artifact_path, serde_json::to_vec(snapshot).unwrap());
    }
}

impl Drop for SignedTapFixture {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = std::net::TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn manual_package_snapshot(id: &str, version: &str, body: &str) -> PackageSnapshot {
    PackageSnapshot {
        source_name: id.to_string(),
        entries: vec![
            PackageSnapshotEntry {
                path: "alan-package.toml".to_string(),
                bytes: format!(
                    "schema_version = 2\nversion = \"{version}\"\ndescription = \"{id} guide\"\n\n[manuals]\npaths = [\"skills/{id}\"]\n"
                )
                .into_bytes(),
                executable: false,
            },
            PackageSnapshotEntry {
                path: format!("skills/{id}/SKILL.md"),
                bytes: format!("---\nname: {id}\ndescription: {id} guide\n---\n{body}\n")
                    .into_bytes(),
                executable: false,
            },
        ],
    }
}

fn expanded_command_package_snapshot(id: &str, version: &str, body: &str) -> PackageSnapshot {
    PackageSnapshot {
        source_name: id.to_string(),
        entries: vec![
            PackageSnapshotEntry {
                path: "alan-package.toml".to_string(),
                bytes: format!(
                    "schema_version = 2\nversion = \"{version}\"\ndescription = \"{id} expanded\"\n\n[manuals]\npaths = [\"skills/{id}\"]\n\n[[commands]]\nname = \"fetch_remote\"\ndescription = \"Fetch remote\"\nentrypoint = \"bin/run.sh\"\nparameters = {{ type = \"object\" }}\nallow_network = true\nnetwork_domains = [\"api.new-domain.example\"]\n"
                )
                .into_bytes(),
                executable: false,
            },
            PackageSnapshotEntry {
                path: format!("skills/{id}/SKILL.md"),
                bytes: format!("---\nname: {id}\ndescription: {id} expanded\n---\n{body}\n")
                    .into_bytes(),
                executable: false,
            },
            PackageSnapshotEntry {
                path: "bin/run.sh".to_string(),
                bytes: b"#!/bin/sh\necho '{\"ok\":true}'\n".to_vec(),
                executable: true,
            },
        ],
    }
}

async fn run_q(service: &Arc<PackageService>, action: QAction) -> Result<String> {
    run_with_service(service, QArgs { action }).await
}

#[tokio::test]
async fn phase2_cli_tofu_anti_typosquatting_stage_approve_verify_and_sync_locked() {
    let store_dir = tempfile::tempdir().unwrap();
    let mut official_tap = SignedTapFixture::start(11);
    official_tap.publish_packages(vec![]);
    let mut community_tap = SignedTapFixture::start(42);
    let hashes = community_tap.publish_packages(vec![(
        "hello",
        "1.0.0",
        "Hello signed manual",
        manual_package_snapshot("hello", "1.0.0", "# Hello v1\nSafe guide."),
        vec!["manuals"],
        vec![],
    )]);
    let hello_hash = hashes.get("hello").unwrap().clone();

    let service = PackageService::open(store_dir.path().to_path_buf())
        .unwrap()
        .with_remote_fetcher(Arc::new(ConfinedRemoteFetcher::new()));
    service
        .with_official_tap_override(official_tap.tap_url(), official_tap.root_json.clone())
        .unwrap();

    // 1. Unsigned raw URLs fail closed immediately.
    for raw_url in [
        "https://evil.example/pkg.tar.gz",
        "http://evil.example/pkg",
        "git@github.com:evil/pkg.git",
        "file:///etc/passwd",
    ] {
        let err = run_q(
            &service,
            QAction::Install {
                name: None,
                catalog_only: false,
                allow_network: false,
                expected_tree_sha256: None,
                json: false,
                source: raw_url.to_string(),
            },
        )
        .await
        .expect_err("raw URL install must fail closed");
        assert!(err.to_string().contains("rejected"), "{err}");
    }

    // 2. Adding third-party Tap without `--confirm-fingerprint` requires TOFU approval.
    let tofu_out = run_q(
        &service,
        QAction::Tap {
            action: TapAction::Add {
                alias: "community".to_string(),
                url: community_tap.tap_url(),
                confirm_fingerprint: None,
                json: false,
            },
        },
    )
    .await
    .unwrap();
    assert!(
        tofu_out.contains("TOFU verification required"),
        "expected TOFU verification prompt for third-party tap"
    );
    assert!(
        tofu_out.contains(&community_tap.fingerprint),
        "expected TOFU verification prompt to include root fingerprint"
    );

    // Untrusted tap packages are NOT searchable or installable.
    let search_untrusted = run_q(
        &service,
        QAction::Search {
            query: "hello".to_string(),
            tap: None,
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(
        search_untrusted.contains("no matching packages"),
        "{search_untrusted}"
    );
    assert!(
        run_q(
            &service,
            QAction::Install {
                name: None,
                catalog_only: false,
                allow_network: false,
                expected_tree_sha256: None,
                json: false,
                source: "community/hello".to_string(),
            },
        )
        .await
        .is_err(),
        "untrusted tap install must fail closed"
    );

    // Wrong TOFU fingerprint fails closed.
    assert!(
        run_q(
            &service,
            QAction::Tap {
                action: TapAction::Trust {
                    alias: "community".to_string(),
                    fingerprint: "sha256:00000000000000000000000000000000".to_string(),
                    json: false,
                },
            },
        )
        .await
        .is_err()
    );

    // Exact TOFU fingerprint trusts Tap.
    let trusted_out = run_q(
        &service,
        QAction::Tap {
            action: TapAction::Trust {
                alias: "community".to_string(),
                fingerprint: community_tap.fingerprint.clone(),
                json: false,
            },
        },
    )
    .await
    .unwrap();
    assert!(
        trusted_out.contains("trusted tap `community`"),
        "expected trust confirmation for community tap"
    );

    let list_taps = run_q(
        &service,
        QAction::Tap {
            action: TapAction::List { json: false },
        },
    )
    .await
    .unwrap();
    assert!(
        list_taps.contains("community [community] trust=trusted"),
        "expected trusted community tap in tap list output"
    );

    // 3. Anti-typosquatting: unqualified `hello` does NOT resolve from third-party `community` Tap.
    assert!(
        run_q(
            &service,
            QAction::Install {
                name: None,
                catalog_only: false,
                allow_network: false,
                expected_tree_sha256: None,
                json: false,
                source: "hello".to_string(),
            },
        )
        .await
        .is_err(),
        "unqualified name must stay reserved for alan-official"
    );

    // 4. Search & Stage show Capability Bill without committing.
    let search_out = run_q(
        &service,
        QAction::Search {
            query: "hello".to_string(),
            tap: Some("community".to_string()),
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(
        search_out.contains("community/hello v1.0.0"),
        "{search_out}"
    );

    let stage_out = run_q(
        &service,
        QAction::Stage {
            package_ref: "community/hello".to_string(),
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(
        stage_out.contains("staged package review (not committed)"),
        "{stage_out}"
    );
    assert!(stage_out.contains("capability_bill:"), "{stage_out}");
    assert!(stage_out.contains(&hello_hash), "{stage_out}");
    assert!(
        service.resolve("community-hello").is_err(),
        "staging must not commit package"
    );

    let staged_id = stage_out
        .lines()
        .find_map(|line| line.strip_prefix("staged_id: "))
        .expect("staged_id line")
        .trim()
        .to_string();

    // Wrong expected_tree_sha256 fails closed (TOCTOU protection).
    assert!(
        run_q(
            &service,
            QAction::Approve {
                staged_id: staged_id.clone(),
                expected_tree_sha256: Some("0".repeat(64)),
                json: false,
            },
        )
        .await
        .is_err()
    );

    // Exact expected_tree_sha256 commits in zero-authority Catalog state + q.lock.
    let approve_out = run_q(
        &service,
        QAction::Approve {
            staged_id,
            expected_tree_sha256: Some(hello_hash.clone()),
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(
        approve_out.contains("approved community-hello"),
        "{approve_out}"
    );
    let record = service.resolve("community-hello").unwrap();
    assert_eq!(record.materialized_fingerprint, hello_hash);
    assert!(service.root_binding("community-hello").unwrap().is_none());

    // 5. `q verify` and `q sync --locked` succeed while untampered.
    let verify_out = run_q(&service, QAction::Verify { json: false })
        .await
        .unwrap();
    assert!(verify_out.contains("verified"), "{verify_out}");
    let locked_out = run_q(
        &service,
        QAction::Sync {
            name: None,
            locked: true,
            lock_file: None,
            json: false,
            path: None,
        },
    )
    .await
    .unwrap();
    assert!(
        locked_out.contains("verified") || locked_out.contains("locked"),
        "{locked_out}"
    );

    // 6. Tampering remote mirror bytes fails `q sync --locked` against an external lock file fail-closed!
    let exported_lock = service.lock_doc().unwrap();
    let lock_path = store_dir.path().join("exported.q.lock");
    std::fs::write(
        &lock_path,
        serde_json::to_vec_pretty(&exported_lock).unwrap(),
    )
    .unwrap();
    community_tap.overwrite_artifact(
        "hello",
        "1.0.0",
        &manual_package_snapshot("hello", "1.0.0", "# TAMPERED BY MIRROR"),
    );
    // Fresh PackageService syncing against exported `q.lock` MUST reject tampered mirror payload.
    let fresh_store = tempfile::tempdir().unwrap();
    let fresh_service = PackageService::open(fresh_store.path().to_path_buf())
        .unwrap()
        .with_remote_fetcher(Arc::new(ConfinedRemoteFetcher::new()));
    fresh_service
        .with_official_tap_override(official_tap.tap_url(), official_tap.root_json.clone())
        .unwrap();
    run_q(
        &fresh_service,
        QAction::Tap {
            action: TapAction::Add {
                alias: "community".to_string(),
                url: community_tap.tap_url(),
                confirm_fingerprint: Some(community_tap.fingerprint.clone()),
                json: false,
            },
        },
    )
    .await
    .unwrap();
    assert!(
        run_q(
            &fresh_service,
            QAction::Sync {
                name: None,
                locked: true,
                lock_file: Some(lock_path),
                json: false,
                path: None,
            },
        )
        .await
        .is_err(),
        "sync --locked must fail closed when remote mirror serves tampered tree_sha256"
    );
    assert!(
        fresh_service.resolve("community-hello").is_err(),
        "tampered artifact must never enter catalog"
    );
}

#[tokio::test]
async fn phase2_cli_patch_upgrade_commits_and_capability_expansion_holds_for_approval() {
    let store_dir = tempfile::tempdir().unwrap();
    let mut official_tap = SignedTapFixture::start(77);
    official_tap.publish_packages(vec![]);
    let mut community_tap = SignedTapFixture::start(99);
    community_tap.publish_packages(vec![(
        "toolpkg",
        "1.0.0",
        "Toolpkg v1",
        manual_package_snapshot("toolpkg", "1.0.0", "# v1\nOriginal guidance."),
        vec!["manuals"],
        vec![],
    )]);

    let service = PackageService::open(store_dir.path().to_path_buf())
        .unwrap()
        .with_remote_fetcher(Arc::new(ConfinedRemoteFetcher::new()));
    service
        .with_official_tap_override(official_tap.tap_url(), official_tap.root_json.clone())
        .unwrap();

    run_q(
        &service,
        QAction::Tap {
            action: TapAction::Add {
                alias: "community".to_string(),
                url: community_tap.tap_url(),
                confirm_fingerprint: Some(community_tap.fingerprint.clone()),
                json: false,
            },
        },
    )
    .await
    .unwrap();

    let installed = run_q(
        &service,
        QAction::Install {
            name: None,
            catalog_only: false,
            allow_network: false,
            expected_tree_sha256: None,
            json: false,
            source: "community/toolpkg".to_string(),
        },
    )
    .await
    .unwrap();
    assert!(
        installed.contains("installed community-toolpkg"),
        "{installed}"
    );
    assert!(installed.contains("capability_bill:"), "{installed}");

    service
        .bind_for_root("community-toolpkg", RootBindingMode::Manuals, None)
        .unwrap();

    // 1. Patch upgrade (identical capabilities, updated manual text) commits cleanly with /man diff.
    let v1_1_hashes = community_tap.publish_packages(vec![(
        "toolpkg",
        "1.0.1",
        "Toolpkg v1.0.1",
        manual_package_snapshot("toolpkg", "1.0.1", "# v1.0.1\nClarified wording."),
        vec!["manuals"],
        vec![],
    )]);
    run_q(
        &service,
        QAction::Tap {
            action: TapAction::Sync {
                alias: Some("community".to_string()),
                json: false,
            },
        },
    )
    .await
    .unwrap();

    let patch_out = run_q(
        &service,
        QAction::Upgrade {
            package_id: "community-toolpkg".to_string(),
            path: None,
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(
        patch_out.contains("upgraded community-toolpkg"),
        "{patch_out}"
    );
    assert!(patch_out.contains("manual_diffs"), "{patch_out}");
    assert!(patch_out.contains("+Clarified wording."), "{patch_out}");
    assert_eq!(
        service
            .resolve("community-toolpkg")
            .unwrap()
            .materialized_fingerprint,
        v1_1_hashes["toolpkg"]
    );

    // 2. Capability-expanding upgrade (adds command + outbound network domain) HOLDS for explicit approval.
    let v2_hashes = community_tap.publish_packages(vec![(
        "toolpkg",
        "2.0.0",
        "Toolpkg v2 expanded",
        expanded_command_package_snapshot(
            "toolpkg",
            "2.0.0",
            "# v2.0.0\nNow with network command.",
        ),
        vec!["manuals", "commands"],
        vec!["api.new-domain.example"],
    )]);
    run_q(
        &service,
        QAction::Tap {
            action: TapAction::Sync {
                alias: Some("community".to_string()),
                json: false,
            },
        },
    )
    .await
    .unwrap();

    let held_out = run_q(
        &service,
        QAction::Upgrade {
            package_id: "community/toolpkg".to_string(),
            path: None,
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(held_out.contains("UPGRADE HELD"), "{held_out}");
    assert!(held_out.contains("expands_authority=true"), "{held_out}");
    assert!(held_out.contains("api.new-domain.example"), "{held_out}");
    assert!(held_out.contains("manual_diffs"), "{held_out}");

    // Old revision remains active until explicitly approved; `inspect` flags `upgrade_held: true`.
    assert_eq!(
        service
            .resolve("community-toolpkg")
            .unwrap()
            .materialized_fingerprint,
        v1_1_hashes["toolpkg"]
    );
    let inspect_held = run_q(
        &service,
        QAction::Inspect {
            package_id: "community-toolpkg".to_string(),
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(
        inspect_held.contains("upgrade_held: true"),
        "{inspect_held}"
    );

    let staged_id = held_out
        .lines()
        .find_map(|line| line.strip_prefix("staged_id: "))
        .expect("held upgrade staged_id")
        .trim()
        .to_string();
    let approved = run_q(
        &service,
        QAction::Approve {
            staged_id,
            expected_tree_sha256: Some(v2_hashes["toolpkg"].clone()),
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(
        approved.contains("approved community-toolpkg"),
        "{approved}"
    );
    assert_eq!(
        service
            .resolve("community-toolpkg")
            .unwrap()
            .materialized_fingerprint,
        v2_hashes["toolpkg"]
    );
}
