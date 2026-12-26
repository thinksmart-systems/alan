//! Unit tests for `HostWakeDispatcher`, loopback test wake server, host-config-only
//! bridge URL policy, debouncing, and `/agent/` wake observer.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use alan_ap::{Fid, FileKind, FileServer, InProcessTransport, OpenMode, reference::MemFs};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::super::store::{
    PairedPeerRecord, PeerRole, RemoteHostConfig, RemoteHostStore, validate_wake_bridge_url,
};
use super::{
    ApnsEnvironment, HostWakeDispatcher, WakeBridgePayload, WakeDispatchConfig, WakeSignal,
    WakeTriggerKind, spawn_host_wake_observer,
};

const TEST_APNS_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const TEST_WAKE_SECRET: &str = "wk_secret_0123456789abcdef0123456789abcdef";

#[derive(Clone, Debug)]
struct RecordedWakeCall {
    path: String,
    wake_secret: String,
    payload: WakeBridgePayload,
}

struct LoopbackWakeServer {
    url: String,
    calls: Arc<Mutex<Vec<RecordedWakeCall>>>,
    fail_next: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl LoopbackWakeServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback wake server");
        let addr = listener.local_addr().expect("local addr");
        let url = format!("http://127.0.0.1:{}/v1/wake", addr.port());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let fail_next = Arc::new(AtomicBool::new(false));
        let calls_bg = Arc::clone(&calls);
        let fail_bg = Arc::clone(&fail_next);

        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let calls = Arc::clone(&calls_bg);
                let fail = Arc::clone(&fail_bg);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let mut header_end = None;
                    let mut content_len = 0usize;
                    while let Ok(n) = stream.read(&mut chunk).await {
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if header_end.is_none()
                            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                        {
                            let head = String::from_utf8_lossy(&buf[..pos]);
                            for line in head.lines() {
                                if let Some((k, v)) = line.split_once(':')
                                    && k.eq_ignore_ascii_case("content-length")
                                {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                            header_end = Some(pos + 4);
                        }
                        if let Some(end) = header_end
                            && buf.len() >= end + content_len
                        {
                            break;
                        }
                    }
                    let Some(body_start) = header_end else {
                        return;
                    };
                    if fail.load(Ordering::SeqCst) {
                        let _ = stream
                            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                        return;
                    }
                    let head = String::from_utf8_lossy(&buf[..body_start - 4]);
                    let path = head
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_string();
                    let mut wake_secret = String::new();
                    for line in head.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.eq_ignore_ascii_case("authorization")
                            && let Some(token) = v.trim().strip_prefix("Bearer ")
                        {
                            wake_secret = token.trim().to_string();
                        }
                    }
                    let body = &buf[body_start..body_start + content_len];
                    if let Ok(payload) = serde_json::from_slice::<WakeBridgePayload>(body) {
                        calls
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .push(RecordedWakeCall {
                                path,
                                wake_secret,
                                payload,
                            });
                    }
                    let _ = stream
                        .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                });
            }
        });

        Self {
            url,
            calls,
            fail_next,
            task,
        }
    }

    fn calls(&self) -> Vec<RecordedWakeCall> {
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn set_fail(&self, fail: bool) {
        self.fail_next.store(fail, Ordering::SeqCst);
    }
}

impl Drop for LoopbackWakeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[test]
fn validate_wake_bridge_url_allows_https_and_cfg_test_loopback_only() {
    assert!(validate_wake_bridge_url("https://wake.example.com/v1/wake").is_ok());
    assert!(validate_wake_bridge_url("http://127.0.0.1:8787/v1/wake").is_ok());
    assert!(validate_wake_bridge_url("http://example.com/v1/wake").is_err());
    assert!(validate_wake_bridge_url("https://user:pass@wake.example.com/v1/wake").is_err());
}

#[tokio::test]
async fn wake_dispatch_uses_host_config_only_and_enforces_content_free_and_debounce() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = RemoteHostStore::from_root(dir.path().join("remote")).expect("store");
    let host_node_id = store.node_id().expect("host node id").to_string();

    let mobile_peer_id = iroh::SecretKey::generate().public().to_string();
    let standard_peer_id = iroh::SecretKey::generate().public().to_string();

    let bridge = LoopbackWakeServer::start().await;

    // Even if a legacy peer record contains a peer-supplied wake_bridge_url, dispatcher MUST ignore
    // it and always use host config `default_bridge_url`.
    store
        .upsert_peer(PairedPeerRecord {
            peer_id: mobile_peer_id,
            device_label: "Morris iPhone".to_string(),
            relay_url: None,
            direct_addrs: Vec::new(),
            paired_at: "1700000000Z".to_string(),
            last_seen_at: None,
            role: PeerRole::OwnerMobile,
            apns_token: Some(TEST_APNS_TOKEN.to_string()),
            wake_secret: Some(TEST_WAKE_SECRET.to_string()),
            wake_bridge_url: Some("https://untrusted-override.invalid/v1/wake".to_string()),
        })
        .expect("upsert mobile peer");

    store
        .upsert_peer(PairedPeerRecord {
            peer_id: standard_peer_id,
            device_label: "Office Mac".to_string(),
            relay_url: None,
            direct_addrs: Vec::new(),
            paired_at: "1700000000Z".to_string(),
            last_seen_at: None,
            role: PeerRole::Standard,
            apns_token: None,
            wake_secret: None,
            wake_bridge_url: None,
        })
        .expect("upsert standard peer");

    // 1. Default RemoteHostConfig is opted OUT (`wake_notifications_enabled == false`).
    let default_cfg = WakeDispatchConfig::from_host_config(&RemoteHostConfig::default());
    assert!(!default_cfg.enabled);
    let disabled_dispatcher =
        HostWakeDispatcher::new(host_node_id.clone(), store.clone(), default_cfg)
            .expect("disabled dispatcher");
    let signal = WakeSignal::blocking_yield("req_01JABC999").expect("valid opaque id");
    let disabled_out = disabled_dispatcher
        .dispatch(&signal)
        .await
        .expect("disabled dispatch");
    assert!(disabled_out.skipped_disabled);
    assert_eq!(disabled_out.sent, 0);
    assert!(bridge.calls().is_empty());

    // 2. Content-free invariant: paths, prompts, and diffs are rejected fail-closed.
    assert!(WakeSignal::blocking_yield("/Users/morris/secret/repo.rs").is_err());
    assert!(WakeSignal::blocking_yield("Approve rm -rf /tmp/foo?").is_err());
    assert!(WakeSignal::proposal("diff --git a/src/main.rs\n+secret").is_err());
    assert!(WakeSignal::blocking_yield("").is_err());

    // 3. Enabled dispatcher delivers strictly content-free payload to host config default_bridge_url.
    let enabled_cfg = WakeDispatchConfig {
        enabled: true,
        default_bridge_url: bridge.url.clone(),
        debounce_window: Duration::from_secs(30),
        peer_cooldown: Duration::from_secs(5),
        request_timeout: Duration::from_secs(5),
        apns_environment: Some(ApnsEnvironment::Sandbox),
    };
    let dispatcher = HostWakeDispatcher::new(host_node_id.clone(), store.clone(), enabled_cfg)
        .expect("enabled dispatcher");

    let t0 = Instant::now();
    let out1 = dispatcher
        .dispatch_at(&signal, t0)
        .await
        .expect("first wake");
    assert_eq!(out1.attempted, 1);
    assert_eq!(out1.sent, 1);
    assert_eq!(out1.debounced, 0);
    assert_eq!(out1.failed, 0);

    let calls = bridge.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, "/v1/wake");
    assert_eq!(calls[0].wake_secret, TEST_WAKE_SECRET);
    assert_eq!(calls[0].payload.peer_id, host_node_id);
    assert_eq!(calls[0].payload.request_id, "req_01JABC999");
    assert_eq!(calls[0].payload.kind, WakeTriggerKind::Yield);
    assert_eq!(
        calls[0].payload.apns_environment,
        Some(ApnsEnvironment::Sandbox)
    );

    // Inspect serialized wire JSON: MUST contain ONLY the exact allowlisted content-free keys.
    let wire_json = serde_json::to_value(&calls[0].payload).expect("serialize payload");
    let obj = wire_json.as_object().expect("json object");
    assert_eq!(obj.len(), 5);
    let serialized = serde_json::to_string(&calls[0].payload).expect("json string");
    assert!(!serialized.contains("prompt"));
    assert!(!serialized.contains("diff"));
    assert!(!serialized.contains('/'));
    let payload_debug = format!("{:?}", calls[0].payload);
    assert!(!payload_debug.contains(TEST_APNS_TOKEN));

    // 4. Repeated wake within debounce_window (30s) is debounced.
    let out_dup = dispatcher
        .dispatch_at(&signal, t0 + Duration::from_secs(10))
        .await
        .expect("debounced wake");
    assert_eq!(out_dup.sent, 0);
    assert_eq!(out_dup.debounced, 1);

    // 5. Different Proposal within peer_cooldown (5s) is debounced; after 5s it dispatches.
    let proposal = WakeSignal::proposal("prop_2026_01").expect("valid proposal id");
    let out_cool = dispatcher
        .dispatch_at(&proposal, t0 + Duration::from_secs(2))
        .await
        .expect("peer cooldown wake");
    assert_eq!(out_cool.sent, 0);
    assert_eq!(out_cool.debounced, 1);

    let out_prop = dispatcher
        .dispatch_at(&proposal, t0 + Duration::from_secs(6))
        .await
        .expect("proposal after cooldown");
    assert_eq!(out_prop.sent, 1);
    assert_eq!(bridge.calls().len(), 2);

    // 6. Same Yield request after debounce_window (30s) is allowed again.
    let out_after_window = dispatcher
        .dispatch_at(&signal, t0 + Duration::from_secs(31))
        .await
        .expect("wake after debounce window");
    assert_eq!(out_after_window.sent, 1);
    assert_eq!(bridge.calls().len(), 3);

    // 7. Bridge outage degrades gracefully (`failed == 1`, returns `Ok`).
    bridge.set_fail(true);
    let another = WakeSignal::blocking_yield("req_outage_1").expect("valid id");
    let out_fail = dispatcher
        .dispatch_at(&another, t0 + Duration::from_secs(40))
        .await
        .expect("graceful degradation on bridge outage");
    assert_eq!(out_fail.sent, 0);
    assert_eq!(out_fail.failed, 1);

    // The observer ticks every two seconds. An outage must not send another
    // request every tick or mark a failed notification as delivered forever.
    bridge.set_fail(false);
    let retry = dispatcher
        .dispatch_at(&another, t0 + Duration::from_secs(42))
        .await
        .expect("suppressed retry");
    assert_eq!(retry.debounced, 1);
    assert!(retry.delivered_peers.is_empty());
    let recovered = dispatcher
        .dispatch_at(&another, t0 + Duration::from_secs(70))
        .await
        .expect("retry after recovery");
    assert_eq!(recovered.sent, 1);
    assert_eq!(recovered.delivered_peers.len(), 1);
}

#[tokio::test]
async fn host_wake_observer_dispatches_blocking_yield_and_proposal_from_agent_namespace() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = RemoteHostStore::from_root(dir.path().join("remote")).expect("store");
    let host_node_id = store.node_id().expect("host node id").to_string();
    let mobile_peer_id = iroh::SecretKey::generate().public().to_string();
    let bridge = LoopbackWakeServer::start().await;

    store
        .upsert_peer(PairedPeerRecord {
            peer_id: mobile_peer_id,
            device_label: "Morris iPhone".to_string(),
            relay_url: None,
            direct_addrs: Vec::new(),
            paired_at: "2026-12-22T00:00:00Z".to_string(),
            last_seen_at: None,
            role: PeerRole::OwnerMobile,
            apns_token: Some(TEST_APNS_TOKEN.to_string()),
            wake_secret: Some(TEST_WAKE_SECRET.to_string()),
            wake_bridge_url: None,
        })
        .expect("upsert mobile peer");

    let fs = Arc::new(MemFs::writable());
    let tree: &[(u64, u64, &str, FileKind)] = &[
        (0, 1, "agent", FileKind::Dir),
        (1, 2, "100", FileKind::Dir),
        (2, 3, "requests", FileKind::Dir),
        (3, 4, "req_live_99", FileKind::Dir),
        (4, 5, "status", FileKind::File),
        (2, 6, "proposals", FileKind::Dir),
        (6, 7, "prop_live_7", FileKind::Dir),
        (7, 8, "status", FileKind::File),
    ];
    for &(parent, fid, name, kind) in tree {
        let parent_fid = if parent == 0 {
            Fid::ROOT
        } else {
            Fid::new(parent)
        };
        fs.create(parent_fid, Fid::new(fid), name, kind)
            .await
            .expect("create node");
    }
    fs.open(Fid::new(5), OpenMode::Write)
        .await
        .expect("open yield status");
    fs.write(Fid::new(5), 0, b"pending\n")
        .await
        .expect("write yield status");
    fs.open(Fid::new(8), OpenMode::Write)
        .await
        .expect("open proposal status");
    fs.write(Fid::new(8), 0, b"pending\n")
        .await
        .expect("write proposal status");

    let dispatcher = Arc::new(
        HostWakeDispatcher::new(
            host_node_id,
            store,
            WakeDispatchConfig {
                enabled: true,
                default_bridge_url: bridge.url.clone(),
                debounce_window: Duration::from_secs(30),
                peer_cooldown: Duration::from_millis(80),
                request_timeout: Duration::from_secs(5),
                apns_environment: None,
            },
        )
        .expect("dispatcher"),
    );

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let handle = spawn_host_wake_observer(
        dispatcher,
        InProcessTransport::new(fs),
        shutdown_rx,
        Duration::from_millis(20),
    );

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if bridge.calls().len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("host wake observer should dispatch both Yield and Proposal wakes");

    let _ = shutdown_tx.send(true);
    let _ = handle.await;

    let calls = bridge.calls();
    assert!(
        calls
            .iter()
            .any(|c| c.payload.kind == WakeTriggerKind::Yield
                && c.payload.request_id == "100:req_live_99")
    );
    assert!(
        calls
            .iter()
            .any(|c| c.payload.kind == WakeTriggerKind::Proposal
                && c.payload.request_id == "100:prop_live_7")
    );
}
