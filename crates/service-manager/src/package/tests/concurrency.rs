use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

#[test]
fn refresh_collects_materialized_revisions_that_never_reached_the_catalog() {
    let service = PackageService::ephemeral().unwrap();
    assert!(
        service
            .execute(PackageCommand::Install {
                request_id: "install".into(),
                package_id: "installed".into(),
                snapshot: native_snapshot("installed", "committed"),
            })
            .unwrap()
            .success
    );
    let catalog = service.catalog().unwrap();
    let unpublished = native_snapshot("unpublished", "uncommitted");
    let revision = fingerprint(&unpublished).unwrap();
    for id in ["installed", "orphan"] {
        {
            let _transaction = service.store.transaction().unwrap();
            PackageMaterializer::new(service.store.root())
                .materialize(id, &revision, &unpublished)
                .unwrap();
        }
        let orphan = service.store.revision_root(id, &revision);
        assert!(orphan.is_dir());
        assert_eq!(service.catalog().unwrap(), catalog);
        assert!(!orphan.exists());
    }
    assert!(service.acquire("installed").is_ok());
}

#[test]
fn refresh_recovers_an_interrupted_removal_without_reopening_the_service() {
    let service = PackageService::ephemeral().unwrap();
    assert!(
        service
            .execute(PackageCommand::Install {
                request_id: "install".into(),
                package_id: "interrupted".into(),
                snapshot: native_snapshot("interrupted", "body"),
            })
            .unwrap()
            .success
    );
    let before = service.catalog().unwrap();
    let staged = {
        let _transaction = service.store.transaction().unwrap();
        service
            .store
            .stage_package_revisions("interrupted")
            .unwrap()
            .unwrap()
    };
    assert!(!staged.active.exists());
    assert_eq!(service.catalog().unwrap(), before);
    assert!(staged.active.is_dir());
    assert!(!staged.staged.exists());
    assert!(service.acquire("interrupted").is_ok());
}

#[test]
fn catalog_refresh_does_not_read_content_but_acquisition_verifies_it() {
    let service = PackageService::ephemeral().unwrap();
    for id in ["intact", "tampered"] {
        assert!(
            service
                .execute(PackageCommand::Install {
                    request_id: id.into(),
                    package_id: id.into(),
                    snapshot: native_snapshot(id, "body"),
                })
                .unwrap()
                .success
        );
    }
    let record = service.resolve("tampered").unwrap();
    let root = service.store.revision_root("tampered", &record.revision);
    fs::write(root.join("manifest.json"), b"{}").unwrap();
    assert_eq!(service.catalog().unwrap().packages.len(), 2);
    assert!(service.acquire("intact").is_ok());
    assert!(service.acquire("tampered").is_err());
}

#[test]
fn independent_services_observe_mutations_and_retain_live_revisions() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("packages");
    let first = PackageService::open(root.clone()).unwrap();
    let second = PackageService::open(root.clone()).unwrap();
    assert!(
        first
            .execute(PackageCommand::Install {
                request_id: "install".into(),
                package_id: "shared".into(),
                snapshot: native_snapshot("shared", "first"),
            })
            .unwrap()
            .success
    );
    let lease = first.acquire("shared").unwrap();
    let old_content = lease.content_root().to_path_buf();
    assert_eq!(
        second.catalog().unwrap().packages["shared"].reference_count,
        1
    );
    assert!(
        second
            .execute(PackageCommand::Upgrade {
                request_id: "upgrade".into(),
                package_id: "shared".into(),
                snapshot: native_snapshot("shared", "second"),
            })
            .unwrap()
            .success
    );
    assert_eq!(
        first.resolve("shared").unwrap(),
        second.resolve("shared").unwrap()
    );
    assert!(
        fs::read_to_string(old_content.join("skills/shared/SKILL.md"))
            .unwrap()
            .contains("first")
    );
    let reopened = PackageService::open(root.clone()).unwrap();
    assert_eq!(
        reopened.catalog().unwrap().packages["shared"].reference_count,
        1
    );
    assert!(
        second
            .execute(PackageCommand::Uninstall {
                request_id: "uninstall".into(),
                package_id: "shared".into(),
            })
            .unwrap()
            .success
    );
    assert_eq!(
        reopened.catalog().unwrap().packages["shared"].state,
        PackageState::Retiring
    );
    drop(first);
    assert!(
        old_content.is_dir(),
        "lease keeps its owner and revision alive"
    );
    drop(lease);
    assert!(second.catalog().unwrap().packages.is_empty());
    assert!(!root.join("revisions/shared").exists());
}

#[test]
fn concurrent_services_do_not_overwrite_each_others_catalog_entries() {
    for force_busy in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("packages");
        let first = PackageService::open(root.clone()).unwrap();
        let second = PackageService::open(root.clone()).unwrap();
        let install = |service: &PackageService, id: &str, request_id: &str| {
            service
                .execute(PackageCommand::Install {
                    request_id: request_id.into(),
                    package_id: id.into(),
                    snapshot: native_snapshot(id, id),
                })
                .unwrap()
        };
        let operation = move || {
            let barrier = std::sync::Barrier::new(2);
            let replies = std::thread::scope(|scope| {
                let handles: Vec<_> = [(&first, "first"), (&second, "second")]
                    .into_iter()
                    .map(|(service, id)| {
                        let barrier = &barrier;
                        scope.spawn(move || {
                            barrier.wait();
                            install(service, id, id)
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|handle| handle.join().unwrap())
                    .collect::<Vec<_>>()
            });
            (first, second, replies)
        };
        let (first, second, replies) = if force_busy {
            let (bounded, value, _, owned) =
                lock_contention::contend(&root, std::time::Duration::from_secs(5), operation);
            assert!(
                bounded && owned,
                "both callers must finish while peer owns the lock"
            );
            value
        } else {
            operation()
        };
        if force_busy {
            assert!(replies.iter().all(|reply| !reply.success));
            assert!(first.catalog().unwrap().packages.is_empty());
        } else {
            assert!(replies.iter().any(|reply| reply.success));
        }
        for ((service, id), reply) in [(&first, "first"), (&second, "second")]
            .into_iter()
            .zip(replies)
        {
            if !reply.success {
                // The operator's bounded busy result is valid under slow/instrumented IO.
                assert_eq!(
                    reply.message,
                    "Package Store busy: lock acquisition exceeded 500 ms"
                );
                assert!(!service.catalog().unwrap().packages.contains_key(id));
                assert!(!root.join("revisions").join(id).exists());
                assert!(install(service, id, &format!("{id}-retry")).success);
            }
        }
        assert_eq!(first.catalog().unwrap(), second.catalog().unwrap());
        assert_eq!(first.catalog().unwrap().packages.len(), 2);
    }
}

#[test]
fn crashed_process_releases_revision_and_staging_is_recovered() {
    for surviving_reference in [false, true] {
        for retiring in [false, true] {
            verify_crash_recovery(surviving_reference, retiring);
        }
    }
}

fn verify_crash_recovery(surviving_reference: bool, retiring: bool) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("packages");
    let service = PackageService::open(root.clone()).unwrap();
    assert!(
        service
            .execute(PackageCommand::Install {
                request_id: "install".into(),
                package_id: "crashed".into(),
                snapshot: native_snapshot("crashed", "body"),
            })
            .unwrap()
            .success
    );
    let survivor = surviving_reference.then(|| service.acquire("crashed").unwrap());
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "package::tests::concurrency::package_crash_worker",
            "--nocapture",
        ])
        .env("ALAN_PACKAGE_CRASH_TEST_ROOT", &root)
        .env(
            "ALAN_PACKAGE_CRASH_TEST_RETIRING",
            if retiring { "1" } else { "0" },
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    loop {
        let mut line = String::new();
        assert_ne!(
            output.read_line(&mut line).unwrap(),
            0,
            "child failed before acquiring lease"
        );
        if line.trim() == "LEASE_READY" {
            break;
        }
    }
    let catalog = service.catalog().unwrap();
    assert_eq!(
        catalog.packages["crashed"].reference_count,
        1 + u64::from(surviving_reference)
    );
    let reopened = PackageService::open(root.clone()).unwrap();
    assert_eq!(
        reopened.catalog().unwrap().packages["crashed"].state,
        if retiring {
            PackageState::Retiring
        } else {
            PackageState::Installed
        }
    );
    let old_revision = service
        .store
        .revision_root("crashed", &catalog.packages["crashed"].revision);
    if !retiring {
        assert!(
            service
                .execute(PackageCommand::Upgrade {
                    request_id: "upgrade".into(),
                    package_id: "crashed".into(),
                    snapshot: native_snapshot("crashed", "upgraded"),
                })
                .unwrap()
                .success
        );
    }
    assert!(old_revision.is_dir());
    child.stdin.take().unwrap().write_all(b"x").unwrap();
    assert!(child.wait().unwrap().success());
    drop(survivor);
    let refreshed = service.catalog().unwrap();
    assert_eq!(refreshed.packages.is_empty(), retiring);
    if !retiring {
        assert_eq!(refreshed.packages["crashed"].reference_count, 0);
    }
    assert_eq!(reopened.catalog().unwrap(), refreshed);
    assert!(!old_revision.exists());
    fs::create_dir_all(root.join("staging/interrupted/source")).unwrap();
    fs::write(root.join("staging/interrupted/source/file"), b"partial").unwrap();
    fs::write(root.join("catalog-interrupted.tmp"), b"partial").unwrap();
    let recovered = PackageService::open(root.clone()).unwrap();
    assert_eq!(recovered.catalog().unwrap(), refreshed);
    assert_eq!(service.catalog().unwrap(), refreshed);
    assert!(!old_revision.exists());
    assert_eq!(fs::read_dir(root.join("leases")).unwrap().count(), 0);
    assert_eq!(fs::read_dir(root.join("staging")).unwrap().count(), 0);
    assert!(!root.join("catalog-interrupted.tmp").exists());
}

#[test]
fn package_crash_worker() {
    let Some(root) = std::env::var_os("ALAN_PACKAGE_CRASH_TEST_ROOT") else {
        return;
    };
    let service = PackageService::open(root.into()).unwrap();
    let _lease = service.acquire("crashed").unwrap();
    if std::env::var("ALAN_PACKAGE_CRASH_TEST_RETIRING").unwrap() == "1" {
        assert!(
            service
                .execute(PackageCommand::Uninstall {
                    request_id: "remove".into(),
                    package_id: "crashed".into(),
                })
                .unwrap()
                .success
        );
    }
    println!("LEASE_READY");
    std::io::stdout().flush().unwrap();
    std::io::stdin().read_exact(&mut [0]).unwrap();
    // Emulate process death: OS locks close, but Rust lease cleanup never runs.
    std::process::exit(0);
}

#[cfg(unix)]
#[test]
fn lease_scan_rejects_symlinks_without_removing_the_target() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("packages");
    let service = PackageService::open(root.clone()).unwrap();
    let victim = directory.path().join("victim");
    fs::write(&victim, b"keep").unwrap();
    std::os::unix::fs::symlink(&victim, root.join("leases/unsafe")).unwrap();
    assert!(PackageService::open(root).is_err());
    assert_eq!(fs::read(&victim).unwrap(), b"keep");
    drop(service);
}

#[test]
fn preinstalled_retirement_preserves_live_leases_and_operator_packages() {
    let service = PackageService::ephemeral().unwrap();
    service
        .seed_preinstalled("obsolete", native_snapshot("old", "body"))
        .unwrap();
    service
        .seed_preinstalled("current", native_snapshot("current", "body"))
        .unwrap();
    let peer = PackageService::open(service.store.root().to_path_buf()).unwrap();
    let lease = peer.acquire("obsolete").unwrap();
    service.retire_preinstalled("obsolete").unwrap();
    assert!(peer.resolve("obsolete").is_err());
    assert!(peer.acquire("obsolete").is_err());
    assert!(lease.content_root().is_dir());
    assert_eq!(
        service.catalog().unwrap().packages["obsolete"].state,
        PackageState::Retiring
    );
    let generation = service.catalog().unwrap().generation;
    service.retire_preinstalled("obsolete").unwrap();
    assert_eq!(service.catalog().unwrap().generation, generation);
    drop(lease);
    assert!(!service.catalog().unwrap().packages.contains_key("obsolete"));
    assert!(!service.store.root().join("revisions/obsolete").exists());
    assert!(peer.resolve("current").is_ok());
    service.retire_preinstalled("current").unwrap();
    service.retire_preinstalled("current").unwrap();
    assert!(peer.resolve("current").is_err());
    let installed = service
        .execute(PackageCommand::Install {
            request_id: "operator".into(),
            package_id: "obsolete".into(),
            snapshot: native_snapshot("operator", "authored"),
        })
        .unwrap();
    assert!(installed.success);
    service.retire_preinstalled("obsolete").unwrap();
    assert_eq!(
        peer.resolve("obsolete").unwrap().kind,
        PackageKind::Installed
    );
}

#[test]
fn concurrent_duplicate_local_uninstall_executes_once_and_preserves_success_result() {
    use std::thread;
    let service = PackageService::ephemeral().unwrap();
    let installed = service
        .execute(PackageCommand::Install {
            request_id: "setup-install".into(),
            package_id: "target-pkg".into(),
            snapshot: native_snapshot("target", "body"),
        })
        .unwrap();
    assert!(installed.success, "{}", installed.message);

    // Hold `operation` so Thread 1 reserves `dup-uninstall` in `in_flight_requests` and blocks
    // right before running `remove_package`.
    let op_guard = service.operation.lock().unwrap();
    let svc_t1 = service.clone();
    let t1 = thread::spawn(move || {
        svc_t1.execute(PackageCommand::Uninstall {
            request_id: "dup-uninstall".into(),
            package_id: "target-pkg".into(),
        })
    });

    while !service
        .state
        .lock()
        .unwrap()
        .in_flight_requests
        .contains("dup-uninstall")
    {
        thread::yield_now();
    }

    // Concurrent redeliveries via BOTH global `/ctl` and per-package `/installed/<pkg>/ctl`
    // must fail immediately without queueing behind `operation` or overwriting the first outcome.
    let dup_global = service
        .execute(PackageCommand::Uninstall {
            request_id: "dup-uninstall".into(),
            package_id: "target-pkg".into(),
        })
        .unwrap_err();
    assert!(
        dup_global
            .to_string()
            .contains("duplicate package request id"),
        "{dup_global:#}"
    );
    let dup_item = service
        .execute_item_command(
            "target-pkg",
            PackageItemCommand::Uninstall {
                request_id: Some("dup-uninstall".into()),
            },
        )
        .unwrap_err();
    assert!(
        dup_item
            .to_string()
            .contains("duplicate package request id"),
        "{dup_item:#}"
    );

    drop(op_guard);
    let first = t1.join().unwrap().unwrap();
    assert!(first.success, "{}", first.message);
    assert_eq!(first.action, "uninstall");

    let recorded = service
        .results_snapshot()
        .remove("dup-uninstall")
        .expect("result recorded");
    assert!(recorded.success);
    assert_eq!(recorded.action, "uninstall");
    assert!(service.state.lock().unwrap().in_flight_requests.is_empty());

    // Post-completion redelivery must still be rejected and preserve the original success result.
    let dup_after = service
        .execute(PackageCommand::Uninstall {
            request_id: "dup-uninstall".into(),
            package_id: "target-pkg".into(),
        })
        .unwrap_err();
    assert!(
        dup_after
            .to_string()
            .contains("duplicate package request id"),
        "{dup_after:#}"
    );
    assert!(service.results_snapshot()["dup-uninstall"].success);
}

#[test]
fn concurrent_duplicate_remote_stage_executes_once_and_cleans_up_on_panic() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Mutex as StdMutex, mpsc};
    use std::thread;

    use chrono::{Duration, Utc};

    use super::phase2_tuf_and_taps::{MockRemoteFixture, SignedTapHarness};
    use crate::package::materializer::materialize_in_memory;
    use crate::package::remote::{RemoteFetchLimits, RemoteFetcher, StagedRequester};
    use crate::package::tuf::TapTargetEntry;

    #[derive(Debug)]
    struct BlockingFetcher {
        inner: Arc<MockRemoteFixture>,
        snapshot_calls: AtomicUsize,
        panic_on_snapshot: AtomicBool,
        started_tx: StdMutex<Option<mpsc::Sender<()>>>,
        release_rx: StdMutex<Option<mpsc::Receiver<()>>>,
    }

    impl RemoteFetcher for BlockingFetcher {
        fn fetch_bytes(
            &self,
            url: &str,
            allowed_origin: &str,
            limits: &RemoteFetchLimits,
        ) -> anyhow::Result<Vec<u8>> {
            self.inner.fetch_bytes(url, allowed_origin, limits)
        }

        fn fetch_package_snapshot(
            &self,
            url: &str,
            allowed_origin: &str,
            commit: Option<&str>,
            limits: &RemoteFetchLimits,
        ) -> anyhow::Result<PackageSnapshot> {
            self.snapshot_calls.fetch_add(1, Ordering::SeqCst);
            if self.panic_on_snapshot.load(Ordering::SeqCst) {
                panic!("simulated fetcher panic");
            }
            if let Some(tx) = self.started_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release_rx.lock().unwrap().take() {
                let _ = rx.recv();
            }
            self.inner
                .fetch_package_snapshot(url, allowed_origin, commit, limits)
        }
    }

    let tap = SignedTapHarness::new("https://tap.conc.example", 41);
    let inner = Arc::new(MockRemoteFixture::default());
    let snap = native_snapshot("helper", "Remote clean skill body.");
    let (_, mat) = materialize_in_memory(&snap).unwrap();
    let target = TapTargetEntry {
        id: "helper".to_string(),
        version: "1.0.0".to_string(),
        description: Some("Helper skill".to_string()),
        facets: vec!["manuals".to_string()],
        network_domains: Vec::new(),
        artifact_url: "https://tap.conc.example/artifacts/helper-1.0.0".to_string(),
        commit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
        tree_sha256: mat.tree_fingerprint,
        attestation: None,
    };
    inner.put_snapshot(&target.artifact_url, snap);
    tap.publish(
        &inner,
        1,
        Utc::now() + Duration::hours(12),
        BTreeMap::from([("helper".to_string(), target)]),
    );

    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let fetcher = Arc::new(BlockingFetcher {
        inner,
        snapshot_calls: AtomicUsize::new(0),
        panic_on_snapshot: AtomicBool::new(false),
        started_tx: StdMutex::new(Some(started_tx)),
        release_rx: StdMutex::new(Some(release_rx)),
    });
    let service = PackageService::ephemeral()
        .unwrap()
        .with_remote_fetcher(fetcher.clone());
    let added = service
        .execute(PackageCommand::TapAdd {
            request_id: "add-conc-tap".into(),
            alias: "conc".into(),
            url: tap.base_url,
            confirm_fingerprint: Some(tap.root_fp),
        })
        .unwrap();
    assert!(added.success, "{}", added.message);

    let svc_t1 = service.clone();
    let t1 = thread::spawn(move || {
        svc_t1.execute(PackageCommand::StageRemote {
            request_id: "dup-stage".into(),
            package_ref: "conc/helper".into(),
            requested_by: StagedRequester::Agent,
        })
    });

    // Wait until Thread 1 is blocked inside remote snapshot fetch (outside `self.operation`).
    started_rx.recv().unwrap();

    // Concurrent redelivery with the same request_id must fail immediately without fetching.
    let dup = service
        .execute(PackageCommand::StageRemote {
            request_id: "dup-stage".into(),
            package_ref: "conc/helper".into(),
            requested_by: StagedRequester::Agent,
        })
        .unwrap_err();
    assert!(
        dup.to_string().contains("duplicate package request id"),
        "{dup:#}"
    );

    // Unrelated local commands remain unblocked while remote fetch runs outside `self.operation`.
    let listed = service
        .execute(PackageCommand::List {
            request_id: "list-while-fetching".into(),
        })
        .unwrap();
    assert!(listed.success);

    release_tx.send(()).unwrap();
    let first = t1.join().unwrap().unwrap();
    assert!(first.success, "{}", first.message);
    assert_eq!(fetcher.snapshot_calls.load(Ordering::SeqCst), 1);
    assert_eq!(service.list_staged_reviews().unwrap().len(), 1);
    assert!(service.results_snapshot()["dup-stage"].success);
    assert!(service.state.lock().unwrap().in_flight_requests.is_empty());

    // Drop guard cleanup: a panic during fetch must release the in-flight reservation cleanly.
    fetcher.panic_on_snapshot.store(true, Ordering::SeqCst);
    let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = service.execute(PackageCommand::StageRemote {
            request_id: "panic-stage".into(),
            package_ref: "conc/helper".into(),
            requested_by: StagedRequester::Agent,
        });
    }));
    assert!(panic_res.is_err());
    assert!(service.state.lock().unwrap().in_flight_requests.is_empty());
}
