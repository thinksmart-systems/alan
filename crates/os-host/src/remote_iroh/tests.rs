//! Automated integration tests for Iroh `aP` transport, zero-account pairing,
//! fail-closed rejection, lease reattachment, relay config, and immediate revocation.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use alan_kernel::Pid;
use alan_shell::Shell;
use async_trait::async_trait;

use super::backend::{RemoteAccessBackend, StandaloneRemoteAccessBackend};
use super::{
    IrohRelayConfig, IrohRemoteClient, IrohRemoteServer, IrohTransportConfig, PairingToken,
    RemoteHostOffline, RemoteHostStore, SleepAssertionGuard, SleepAssertionStatus,
};

struct StubNamespaceServer {
    banner: String,
    fids: Mutex<HashMap<Fid, String>>,
}

impl StubNamespaceServer {
    fn new(banner: String) -> Self {
        Self {
            banner,
            fids: Mutex::new(HashMap::from([(Fid::ROOT, "/".to_string())])),
        }
    }
}

#[async_trait]
impl FileServer for StubNamespaceServer {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let base = self
            .fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&fid)
            .cloned()
            .ok_or(ErrorCode::NotFound)?;
        let mut path = base;
        for name in names {
            if !path.ends_with('/') {
                path.push('/');
            }
            path.push_str(name);
        }
        let kind = if path == "/" || path == "/agent" || path == "/agent/root" {
            FileKind::Dir
        } else if path == "/agent/root/status" {
            FileKind::File
        } else {
            return Err(ErrorCode::NotFound);
        };
        self.fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(newfid, path);
        Ok(Qid {
            kind,
            version: 0,
            path: 1,
        })
    }

    async fn open(&self, fid: Fid, _mode: OpenMode) -> Result<Qid, ErrorCode> {
        let path = self
            .fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&fid)
            .cloned()
            .ok_or(ErrorCode::NotFound)?;
        let kind = if path == "/agent/root/status" {
            FileKind::File
        } else {
            FileKind::Dir
        };
        Ok(Qid {
            kind,
            version: 0,
            path: 1,
        })
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let path = self
            .fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&fid)
            .cloned()
            .ok_or(ErrorCode::NotFound)?;
        let data = match path.as_str() {
            "/" => b"agent\n".to_vec(),
            "/agent" => b"root\n".to_vec(),
            "/agent/root" => b"status\n".to_vec(),
            "/agent/root/status" => self.banner.as_bytes().to_vec(),
            _ => return Err(ErrorCode::NotFound),
        };
        let start = offset as usize;
        if start >= data.len() {
            return Ok(Vec::new());
        }
        let end = data.len().min(start + count as usize);
        Ok(data[start..end].to_vec())
    }

    async fn write(&self, _fid: Fid, _offset: Offset, _data: &[u8]) -> Result<u32, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let path = self
            .fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&fid)
            .cloned()
            .ok_or(ErrorCode::NotFound)?;
        let kind = if path == "/agent/root/status" {
            FileKind::File
        } else {
            FileKind::Dir
        };
        Ok(Stat {
            name: path,
            qid: Qid {
                kind,
                version: 0,
                path: 1,
            },
            length: self.banner.len() as u64,
            executable: false,
            writable: false,
        })
    }

    async fn create(
        &self,
        _fid: Fid,
        _newfid: Fid,
        _name: &str,
        _kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&fid);
        Ok(())
    }
}

fn make_test_backend(
    created_count: Arc<AtomicU64>,
    terminated_pids: Arc<Mutex<Vec<u64>>>,
) -> Arc<StandaloneRemoteAccessBackend> {
    let next_pid = Arc::new(AtomicU64::new(100));
    Arc::new(StandaloneRemoteAccessBackend::new(
        Arc::new(move |peer| {
            let pid_num = next_pid.fetch_add(1, Ordering::SeqCst);
            created_count.fetch_add(1, Ordering::SeqCst);
            let server: Arc<dyn FileServer> = Arc::new(StubNamespaceServer::new(format!(
                "pid={pid_num};peer={}\n",
                peer.peer_id
            )));
            (Pid::new(pid_num), server)
        }),
        Arc::new(move |pid| {
            terminated_pids
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(pid.as_u64());
        }),
        Duration::from_secs(300),
    ))
}

#[test]
fn pairing_token_round_trip_and_qr_render() {
    let key = iroh::SecretKey::generate();
    let token = PairingToken {
        host_node_id: key.public().to_string(),
        pairing_nonce: "0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
        relay_hint: Some("https://relay.example.com/".to_string()),
        direct_addrs: vec!["127.0.0.1:4433".to_string()],
    };
    let encoded = token.encode();
    assert!(encoded.starts_with("alan-pair-v1:"));
    let parsed = PairingToken::parse(&encoded).expect("parse encoded pairing token");
    assert_eq!(parsed, token);

    let qr = token.render_terminal_qr().expect("render terminal QR");
    assert!(qr.contains('█') || qr.contains('▀') || qr.contains('▄'));
}

#[test]
fn relay_config_accepts_default_disabled_and_custom_self_hosted_urls() {
    assert!(IrohRelayConfig::Default.to_relay_mode().is_ok());
    assert!(IrohRelayConfig::Disabled.to_relay_mode().is_ok());
    let custom = IrohRelayConfig::from_urls(vec!["https://relay.thinksmart.systems/".to_string()]);
    assert!(custom.to_relay_mode().is_ok());

    let invalid = IrohRelayConfig::Custom(vec!["not a valid url".to_string()]);
    assert!(invalid.to_relay_mode().is_err());
}

#[test]
fn host_store_persists_stable_node_id_across_reloads() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = RemoteHostStore::from_root(dir.path().join("remote")).expect("store");
    let first = store.node_id().expect("first node id");
    let second = store.node_id().expect("second node id");
    assert_eq!(first, second);
}

#[test]
fn sleep_assertion_disabled_returns_disabled_status() {
    let guard = SleepAssertionGuard::acquire_for_remote_reachability(false, "test");
    assert_eq!(guard.status(), SleepAssertionStatus::Disabled);
}

#[test]
fn remote_host_config_defaults_to_sleep_prevention_enabled_when_file_absent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = RemoteHostStore::from_root(dir.path().join("remote")).expect("store");
    let cfg = store.load_config().expect("load default config");
    assert!(cfg.prevent_idle_sleep_on_ac);
    assert!(cfg.relay_urls.is_empty());
}

#[test]
fn peer_store_serializes_concurrent_revoke_and_touch_without_restoring_revoked_peer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = RemoteHostStore::from_root(dir.path().join("remote")).expect("store");
    let peer_id = iroh::SecretKey::generate().public().to_string();
    store
        .upsert_peer(super::PairedPeerRecord {
            peer_id: peer_id.clone(),
            device_label: "air".to_string(),
            relay_url: None,
            direct_addrs: Vec::new(),
            paired_at: "2026-12-22T00:00:00Z".to_string(),
            last_seen_at: None,
        })
        .expect("upsert peer");

    let store_touch = store.clone();
    let touch_peer_id = peer_id.clone();
    let touch_thread = std::thread::spawn(move || {
        for idx in 0..50 {
            store_touch
                .touch_peer(&touch_peer_id, format!("2026-12-22T00:00:{idx:02}Z"))
                .expect("touch peer");
        }
    });

    let removed = store.remove_peer("air").expect("remove peer");
    assert!(removed.is_some());
    touch_thread.join().expect("join touch thread");
    assert!(
        !store.is_allowed(&peer_id).expect("is_allowed"),
        "revoked peer must never be restored by a concurrent touch_peer"
    );
}

#[tokio::test]
async fn unpaired_node_id_is_rejected_fail_closed_before_remote_access() {
    let host_dir = tempfile::tempdir().expect("host tempdir");
    let client_dir = tempfile::tempdir().expect("client tempdir");
    let host_store =
        RemoteHostStore::from_root(host_dir.path().join("remote")).expect("host store");
    let client_store =
        RemoteHostStore::from_root(client_dir.path().join("remote")).expect("client store");

    let created = Arc::new(AtomicU64::new(0));
    let terminated = Arc::new(Mutex::new(Vec::new()));
    let backend = make_test_backend(Arc::clone(&created), Arc::clone(&terminated));

    let server = IrohRemoteServer::start(
        host_store,
        backend,
        IrohTransportConfig {
            relay: IrohRelayConfig::Disabled,
            host_label: "home-mac".to_string(),
            prevent_idle_sleep_on_ac: false,
        },
    )
    .await
    .expect("start iroh server");

    let addr = server.endpoint_addr();
    let err = IrohRemoteClient::connect_endpoint_addr(
        &client_store,
        addr,
        "home-mac",
        IrohRelayConfig::Disabled,
        None,
        Duration::from_secs(5),
    )
    .await
    .err()
    .expect("unpaired peer must be rejected fail-closed");

    assert!(
        !err.to_string().contains("timed out"),
        "unpaired peer must be rejected immediately, not time out: {err}"
    );
    assert_eq!(
        created.load(Ordering::SeqCst),
        0,
        "unpaired peer must never reach /srv/remote-access or spawn an entry process"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn expired_and_reused_pairing_secrets_are_rejected_fail_closed() {
    let host_dir = tempfile::tempdir().expect("host tempdir");
    let client_a_dir = tempfile::tempdir().expect("client a tempdir");
    let client_b_dir = tempfile::tempdir().expect("client b tempdir");
    let host_store =
        RemoteHostStore::from_root(host_dir.path().join("remote")).expect("host store");
    let client_a_store =
        RemoteHostStore::from_root(client_a_dir.path().join("remote")).expect("client a store");
    let client_b_store =
        RemoteHostStore::from_root(client_b_dir.path().join("remote")).expect("client b store");

    let backend = make_test_backend(
        Arc::new(AtomicU64::new(0)),
        Arc::new(Mutex::new(Vec::new())),
    );
    let server = IrohRemoteServer::start(
        host_store.clone(),
        backend,
        IrohTransportConfig {
            relay: IrohRelayConfig::Disabled,
            host_label: "studio-mac".to_string(),
            prevent_idle_sleep_on_ac: false,
        },
    )
    .await
    .expect("start iroh server");

    // 1. Expired pairing secret is rejected and records no allowlist entry.
    let expired_token = server.issue_pairing_token(Duration::from_millis(10), None);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let expired_err = IrohRemoteClient::pair_with_token(
        &client_a_store,
        &expired_token,
        "air-a",
        IrohRelayConfig::Disabled,
        Duration::from_secs(5),
    )
    .await
    .expect_err("expired pairing token must be rejected");
    assert!(
        expired_err.to_string().contains("expired") || expired_err.to_string().contains("invalid")
    );
    assert!(host_store.list_peers().expect("list peers").is_empty());
    assert!(client_a_store.list_peers().expect("list peers").is_empty());

    // 2. Single-use secret succeeds once for client A, then fails closed when reused by client B.
    let token = server.issue_pairing_token(Duration::from_secs(60), None);
    let paired = IrohRemoteClient::pair_with_token(
        &client_a_store,
        &token,
        "air-a",
        IrohRelayConfig::Disabled,
        Duration::from_secs(5),
    )
    .await
    .expect("first pairing with valid token succeeds");
    assert_eq!(paired.peer_id, server.node_id().to_string());
    assert_eq!(paired.device_label, "studio-mac");

    let reuse_err = IrohRemoteClient::pair_with_token(
        &client_b_store,
        &token,
        "air-b",
        IrohRelayConfig::Disabled,
        Duration::from_secs(5),
    )
    .await
    .expect_err("reused pairing token must be rejected");
    assert!(
        reuse_err.to_string().contains("already used") || reuse_err.to_string().contains("invalid")
    );
    assert_eq!(host_store.list_peers().expect("list peers").len(), 1);
    assert!(client_b_store.list_peers().expect("list peers").is_empty());

    server.shutdown().await;
}

#[tokio::test]
async fn paired_peer_attaches_reattaches_lease_and_revocation_terminates_lineage() {
    let host_dir = tempfile::tempdir().expect("host tempdir");
    let client_dir = tempfile::tempdir().expect("client tempdir");
    let host_store =
        RemoteHostStore::from_root(host_dir.path().join("remote")).expect("host store");
    let client_store =
        RemoteHostStore::from_root(client_dir.path().join("remote")).expect("client store");

    let created = Arc::new(AtomicU64::new(0));
    let terminated = Arc::new(Mutex::new(Vec::new()));
    let backend = make_test_backend(Arc::clone(&created), Arc::clone(&terminated));

    let server = IrohRemoteServer::start(
        host_store.clone(),
        Arc::clone(&backend) as Arc<dyn RemoteAccessBackend>,
        IrohTransportConfig {
            relay: IrohRelayConfig::Disabled,
            host_label: "mac-studio".to_string(),
            prevent_idle_sleep_on_ac: false,
        },
    )
    .await
    .expect("start iroh server");

    // Pair client with host using short-lived token.
    let token = server.issue_pairing_token(Duration::from_secs(60), None);
    let paired = IrohRemoteClient::pair_with_token(
        &client_store,
        &token,
        "macbook-air",
        IrohRelayConfig::Disabled,
        Duration::from_secs(5),
    )
    .await
    .expect("pair client with host");
    assert_eq!(paired.device_label, "mac-studio");

    // 1. Fresh attach over alan/ap/1 completes /srv/remote-access handoff.
    let attached = IrohRemoteClient::connect_peer(
        &client_store,
        "mac-studio",
        IrohRelayConfig::Disabled,
        None,
        Duration::from_secs(5),
    )
    .await
    .expect("fresh remote attach");
    let first_pid = attached.entry_pid;
    let lease_id = attached.lease_id.clone();
    assert_eq!(created.load(Ordering::SeqCst), 1);

    let status = Shell::new(attached.root.clone())
        .cat("/agent/root/status")
        .await
        .expect("read remote namespace over Iroh aP");
    let status_text = String::from_utf8(status).expect("utf8");
    assert!(status_text.contains(&format!("pid={first_pid};")));

    // 2. Drop transport and reattach the same lease without re-driving / spawning a second process.
    attached.disconnect().await;
    let reattached = IrohRemoteClient::connect_peer(
        &client_store,
        "mac-studio",
        IrohRelayConfig::Disabled,
        Some(&lease_id),
        Duration::from_secs(5),
    )
    .await
    .expect("reattach existing lease after transport drop");
    assert_eq!(reattached.entry_pid, first_pid);
    assert_eq!(
        created.load(Ordering::SeqCst),
        1,
        "lease reattachment must not re-drive or spawn a new entry process"
    );
    let status_after = Shell::new(reattached.root.clone())
        .cat("/agent/root/status")
        .await
        .expect("read remote namespace after reattach");
    assert_eq!(status_after, status_text.as_bytes());

    // 3. Revoking the peer immediately removes allowlist, drops QUIC connection, and kills lineage.
    let report = server
        .revoke_peer("macbook-air")
        .await
        .expect("revoke peer")
        .expect("peer existed");
    assert_eq!(report.revoked_leases, vec![lease_id.clone()]);
    assert_eq!(report.terminated_pids, vec![first_pid]);
    assert!(host_store.list_peers().expect("list peers").is_empty());
    assert_eq!(
        *terminated.lock().unwrap_or_else(|p| p.into_inner()),
        vec![first_pid]
    );

    // Subsequent aP call on the dropped connection fails.
    let post_revoke = tokio::time::timeout(
        Duration::from_secs(2),
        Shell::new(reattached.root.clone()).cat("/agent/root/status"),
    )
    .await;
    assert!(
        matches!(post_revoke, Ok(Err(_)) | Err(_)),
        "active remote aP stream must fail immediately after revocation"
    );

    // Subsequent reconnect attempt from the revoked peer fails closed.
    let reconnect_err = IrohRemoteClient::connect_peer(
        &client_store,
        "mac-studio",
        IrohRelayConfig::Disabled,
        None,
        Duration::from_secs(3),
    )
    .await
    .err()
    .expect("revoked peer reconnect must fail closed");
    assert!(!reconnect_err.to_string().is_empty());

    server.shutdown().await;
}

#[tokio::test]
async fn unreachable_peer_reports_truthful_offline_error() {
    let client_dir = tempfile::tempdir().expect("client tempdir");
    let client_store =
        RemoteHostStore::from_root(client_dir.path().join("remote")).expect("client store");
    let offline_key = iroh::SecretKey::generate();
    let offline_addr = iroh::EndpointAddr::new(offline_key.public())
        .with_ip_addr("127.0.0.1:1".parse().expect("loopback sock"));

    let err = IrohRemoteClient::connect_endpoint_addr(
        &client_store,
        offline_addr,
        "sleeping-mac",
        IrohRelayConfig::Disabled,
        None,
        Duration::from_millis(600),
    )
    .await
    .err()
    .expect("offline host must return error");
    assert!(
        err.downcast_ref::<RemoteHostOffline>().is_some() || err.to_string().contains("offline"),
        "expected truthful offline error, got: {err}"
    );
}
