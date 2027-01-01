use super::*;
use alan_agent_engine::runtime::metrics::{UiActivityState, UiBudgetSnapshot};
use alan_ap::{ErrorCode, Fid, OpenMode, Request, Response};
use alan_kernel::Namespace;
use serde_json::Value;
use std::time::Duration;

fn empty() -> LiveNamespace {
    LiveNamespace::new(Namespace::new())
}

async fn walk(t: &InProcessTransport, path: &str) -> Result<Fid, ErrorCode> {
    let newfid = Fid::fresh();
    t.call(Request::Walk {
        fid: Fid::ROOT,
        newfid,
        names: path.split('/').map(str::to_owned).collect(),
    })
    .await?;
    Ok(newfid)
}

async fn open(t: &InProcessTransport, path: &str) -> Fid {
    let fid = walk(t, path).await.unwrap();
    t.call(Request::Open {
        fid,
        mode: OpenMode::Read,
    })
    .await
    .unwrap();
    fid
}

async fn read(t: &InProcessTransport, fid: Fid, offset: u64) -> Vec<u8> {
    let Response::Read { data } = t
        .call(Request::Read {
            fid,
            offset,
            count: 65536,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    data
}

async fn document(t: &InProcessTransport, path: &str) -> Value {
    let fid = open(t, path).await;
    let bytes = read(t, fid, 0).await;
    t.call(Request::Clunk { fid }).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn sample(tokens: Option<u64>) -> Observation {
    Observation::Generation {
        input: tokens,
        output: Some(2),
        cost_usd: Some(0.125),
        context_window: Some(100),
    }
}

#[tokio::test]
async fn subscriptions_wake_on_generation_and_missing_fields_stay_unknown() {
    let hub = Hub::default();
    let t = hub.client();
    let root = hub.start(1, None, None, &empty());
    let observe = root.sink();
    assert!(document(&t, "workstreams/@1.json").await["last_command_backend"].is_null());
    observe(Observation::CommandBackend("simulated".into()));
    observe(Observation::Activity(UiActivityState::Running));
    observe(Observation::Budget(UiBudgetSnapshot {
        max_model_calls: 10,
        ..Default::default()
    }));
    let events = open(&t, "events").await;
    let offset = read(&t, events, 0).await.len() as u64;
    let pending = read(&t, events, offset);
    tokio::pin!(pending);
    assert!(
        tokio::time::timeout(Duration::from_millis(10), &mut pending)
            .await
            .is_err()
    );
    observe(sample(Some(14)));
    let bytes = tokio::time::timeout(Duration::from_secs(2), pending)
        .await
        .unwrap();
    let event: Value = serde_json::from_slice(&bytes).unwrap();
    let totals = document(&t, "summary.json").await;
    assert_eq!(event["kind"], "generation");
    assert_eq!(event["seq"], totals["seq"]);
    assert_eq!(totals["running"], 1);
    assert_eq!(totals["total_tokens"], 16);
    assert_eq!(totals["context_utilization"], 0.14);
    assert_eq!(totals["cost_usd"], 0.125);
    assert_eq!(totals["budgets"][0]["limits"]["max_model_calls"], 10);
    assert_eq!(totals["budgets"][0]["remaining"]["model_calls"], 10);
    assert!(totals["budgets"][0]["remaining"]["tool_calls"].is_null());
    observe(sample(None));
    let totals = document(&t, "summary.json").await;
    assert_eq!(totals["partial"], true);
    assert!(totals["total_tokens"].is_null());
    assert_eq!(totals["output_tokens"], 4);
    drop(root);
    observe(sample(Some(10)));
    let last = document(&t, "workstreams/@1.json").await;
    assert_eq!(last["generations"], 2);
    assert_eq!(last["last_command_backend"], "simulated");
    assert_eq!(last["state"], "exited");
}

#[tokio::test]
async fn each_family_has_a_private_stream_and_delegation_never_reuses_parent_mount() {
    let hub = Hub::default();
    let ns = empty();
    let _root = hub.start(1, None, None, &ns);
    let sibling = empty();
    let _other = hub.start(2, None, None, &sibling);
    let grant = ns.snapshot().union_at(PATH).pop().unwrap();
    assert!(hub.owns(1, &grant));
    assert!(!hub.owns(2, &grant));
    let isolated = empty();
    let _omitted = hub.start(3, Some(1), Some("private"), &isolated);
    assert!(isolated.snapshot().union_at(PATH).is_empty());
    let delegated = LiveNamespace::new(ns.snapshot());
    let child = hub.start(4, Some(1), Some("review"), &delegated);
    let self_only = hub.members.lock().unwrap()[&4].mount.clone().unwrap();
    let family = hub.members.lock().unwrap()[&1].mount.clone().unwrap();
    let other = hub.members.lock().unwrap()[&2].mount.clone().unwrap();
    let mounted = delegated.snapshot().union_at(PATH).pop().unwrap();
    assert!(mounted.is_backed_by(&self_only));
    assert!(!mounted.is_backed_by(&family));
    assert_eq!(mounted.access, Access::ReadOnly);
    for (t, n) in [
        (&hub.client(), 4),
        (&family, 3),
        (&other, 1),
        (&self_only, 1),
    ] {
        assert_eq!(document(t, "summary.json").await["idle"], n);
    }
    let path = "workstreams/review.json";
    assert_eq!(walk(&other, path).await.unwrap_err(), ErrorCode::NotFound);
    assert_eq!(
        walk(&self_only, "workstreams/private.json")
            .await
            .unwrap_err(),
        ErrorCode::NotFound
    );
    assert_eq!(document(&self_only, path).await["pid"], 4);
    let events = open(&self_only, "events").await;
    assert!(
        !String::from_utf8(read(&self_only, events, 0).await)
            .unwrap()
            .contains("private")
    );
    let held = open(&self_only, path).await;
    drop(child);
    assert!(!hub.owns(4, &mounted));
    assert_eq!(
        self_only
            .call(Request::Read {
                fid: held,
                offset: 0,
                count: 1024,
            })
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        walk(&self_only, path).await.unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(document(&family, path).await["state"], "exited");
    drop(_root);
    assert_eq!(
        walk(&family, "summary.json").await.unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(document(&hub.client(), path).await["state"], "exited");
}

#[tokio::test]
async fn held_files_are_read_only_and_never_redirect_to_a_new_run() {
    let hub = Hub::default();
    let t = hub.client();
    let _root = hub.start(1, None, None, &empty());
    let child = hub.start(2, Some(1), Some("example"), &empty());
    let path = "workstreams/example.json";
    assert!(walk(&t, "workstreams/../example.json").await.is_err());
    let held = open(&t, path).await;
    let stale = walk(&t, path).await.unwrap();
    let bytes = read(&t, held, 0).await;
    drop(child);
    let _next = hub.start(3, Some(1), Some("example"), &empty());
    assert_eq!(read(&t, held, 10).await, bytes[10..]);
    assert_eq!(document(&t, path).await["pid"], 3);
    assert_eq!(
        t.call(Request::Open {
            fid: stale,
            mode: OpenMode::Read,
        })
        .await
        .unwrap_err(),
        ErrorCode::NotFound
    );
    for request in [
        Request::Open {
            fid: stale,
            mode: OpenMode::Write,
        },
        Request::Remove { fid: held },
        Request::Write {
            fid: held,
            offset: 0,
            data: vec![0],
        },
    ] {
        assert_eq!(t.call(request).await.unwrap_err(), ErrorCode::NoAccess);
    }
}

#[tokio::test]
async fn retention_signals_gaps_and_invalidates_old_epochs() {
    let hub = Hub::default();
    let t = hub.client();
    let root = hub.start(1, None, None, &empty());
    let events = open(&t, "events").await;
    async fn identity(t: &InProcessTransport, path: &str) -> alan_ap::Qid {
        let fid = open(t, path).await;
        let Response::Stat { stat } = t.call(Request::Stat { fid }).await.unwrap() else {
            panic!()
        };
        t.call(Request::Clunk { fid }).await.unwrap();
        stat.qid
    }
    let stream = identity(&t, "events").await;
    let summary = identity(&t, "summary.json").await;
    root.sink()(sample(Some(1)));
    assert_eq!(stream, identity(&t, "events").await);
    assert_ne!(summary, identity(&t, "summary.json").await);
    let old = hub.boot.0.lock().unwrap().events.clone();
    old.append_sync(&vec![0; MAX_EVENTS as usize]);
    let offset = old.len_sync();
    root.sink()(sample(Some(1)));
    assert_ne!(stream, identity(&t, "events").await);
    assert_eq!(old.read(offset, 64).await, b"{\"reopen\":true}\n");
    assert_eq!(
        t.call(Request::Read {
            fid: events,
            offset,
            count: 64,
        })
        .await
        .unwrap_err(),
        ErrorCode::NotFound
    );
    for pid in 2..=(MAX_ROWS as u64 + 1) {
        drop(hub.start(pid, Some(1), None, &empty()));
    }
    let value = document(&t, "summary.json").await;
    assert_eq!(value["evicted"], 1);
    assert_eq!(value["partial"], true);
    assert_eq!(value["idle"], 1);
}

#[tokio::test]
async fn partial_telemetry_and_child_visibility_stay_isolated_across_mixed_scopes() {
    let hub = Hub::default();
    let root_ns = empty();
    let root = hub.start(1, None, None, &root_ns);
    root.sink()(sample(Some(20)));
    root.sink()(Observation::Budget(UiBudgetSnapshot {
        model_calls: 1,
        max_model_calls: 16,
        ..Default::default()
    }));

    // Undelegated child without /mnt/metrics whose provider omits usage and cost.
    let direct_ns = empty();
    let direct = hub.start(2, Some(1), Some("direct-child"), &direct_ns);
    assert!(direct_ns.snapshot().union_at(PATH).is_empty());
    direct.sink()(Observation::Activity(UiActivityState::Paused));
    direct.sink()(Observation::Generation {
        input: None,
        output: None,
        cost_usd: None,
        context_window: Some(100),
    });

    // Delegated child with /mnt/metrics whose provider reports complete usage and cost.
    let bridged_ns = LiveNamespace::new(root_ns.snapshot());
    let bridged = hub.start(3, Some(1), Some("bridged-child"), &bridged_ns);
    assert_eq!(
        bridged_ns.snapshot().union_at(PATH).pop().unwrap().access,
        Access::ReadOnly
    );
    let child_view = hub.members.lock().unwrap()[&3].mount.clone().unwrap();
    bridged.sink()(Observation::Activity(UiActivityState::Running));
    bridged.sink()(Observation::Generation {
        input: Some(100),
        output: Some(12),
        cost_usd: Some(0.25),
        context_window: Some(1000),
    });
    bridged.sink()(Observation::Budget(UiBudgetSnapshot {
        model_calls: 1,
        max_model_calls: 128,
        tool_calls: 1,
        max_tool_calls: 256,
        ..Default::default()
    }));

    // Delegated child sees only its own complete telemetry, never sibling or boot totals.
    let child_summary = document(&child_view, "summary.json").await;
    assert_eq!(child_summary["partial"], false);
    assert_eq!(child_summary["input_tokens"], 100);
    assert_eq!(child_summary["output_tokens"], 12);
    assert_eq!(child_summary["total_tokens"], 112);
    assert_eq!(child_summary["cost_usd"], 0.25);
    assert_eq!(child_summary["budgets"][0]["remaining"]["model_calls"], 127);
    assert_eq!(child_summary["budgets"][0]["remaining"]["tool_calls"], 255);
    assert_eq!(
        walk(&child_view, "workstreams/direct-child.json")
            .await
            .unwrap_err(),
        ErrorCode::NotFound
    );

    // Enclosing client view exposes partial summary without fabricating zeroes for direct-child.
    let boot = hub.client();
    let boot_summary = document(&boot, "summary.json").await;
    assert_eq!(boot_summary["partial"], true);
    assert!(boot_summary["input_tokens"].is_null());
    assert!(boot_summary["output_tokens"].is_null());
    assert!(boot_summary["cost_usd"].is_null());
    assert_eq!(boot_summary["paused"], 1);
    assert_eq!(boot_summary["running"], 1);
    let direct_row = document(&boot, "workstreams/direct-child.json").await;
    assert_eq!(direct_row["state"], "paused");
    assert_eq!(direct_row["partial"], true);
    assert!(direct_row["input_tokens"].is_null());
    assert!(direct_row["cost_usd"].is_null());
    let bridged_row = document(&boot, "workstreams/bridged-child.json").await;
    assert_eq!(bridged_row["partial"], false);
    assert_eq!(bridged_row["input_tokens"], 100);
    assert_eq!(bridged_row["output_tokens"], 12);
    assert_eq!(bridged_row["cost_usd"], 0.25);
}

#[tokio::test]
async fn summary_exposes_additive_runtime_health_counters_live() {
    let hub = Hub::default();
    let t = hub.client();
    let _root = hub.start(1, None, None, &empty());

    let before = document(&t, "summary.json").await;
    let health = &before["runtime_health"];
    assert!(health["system1_routing_failures_total"].is_u64());
    assert!(health["sandbox_profile_build_slow_total"].is_u64());
    assert!(health["sandbox_profile_build_last_ms"].is_u64());
    let desktop_before = health["desktopfs_platform_calls_total"]
        .as_u64()
        .expect("desktopfs_platform_calls_total");
    assert!(health["remote_open_fids"].is_u64());

    let platform = Arc::new(crate::desktopfs::MemoryDesktopPlatform::new());
    let bridge = Arc::new(crate::desktopfs::MemoryNshAgentBridge::new());
    let desktop = crate::desktopfs::DesktopFs::new(
        platform,
        bridge,
        crate::desktopfs::DesktopFsConfig::new(),
    );
    let _ = desktop.discovered_apps().await;

    let after = document(&t, "summary.json").await;
    let desktop_after = after["runtime_health"]["desktopfs_platform_calls_total"]
        .as_u64()
        .expect("desktopfs_platform_calls_total after probe");
    assert!(
        desktop_after > desktop_before,
        "expected desktopfs_platform_calls_total to advance after platform probe ({desktop_before} -> {desktop_after})"
    );
    assert_eq!(after["version"], 1);
    assert_eq!(after["idle"], 1);
}
