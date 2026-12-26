//! Integration tests for M3 Section 1: host-bound pairing roles (blocking client
//! privilege escalation), `owner_mobile` fields (`0600` & secret redaction),
//! host-config-only wake bridge URLs (refusing peer overrides), and non-`cfg(test)`
//! localhost HTTP SSRF rejection.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration test fixtures fail fast"
)]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use alan_ap::{Fid, FileServer, InProcessTransport, OpenMode};
use alan_kernel::{
    Access, Credentials, ExecNamespaceManifest, ExecSpec, LiveNamespace, Namespace, Pid, ProcFs,
};
use alan_service_manager::{REMOTE_ACCESS_EXECUTABLE, RemoteAccessConfig, RemoteAccessService};

use alan_os_host::remote_iroh::{
    HostWakeDispatcher, IrohRelayConfig, IrohRemoteClient, IrohRemoteServer, IrohTransportConfig,
    MobilePairingCredentials, PairedPeerRecord, PeerRole, RemoteHostStore, WakeDispatchConfig,
    WakeSignal, store::validate_wake_bridge_url,
};

const TEST_APNS_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const TEST_WAKE_SECRET: &str = "wk_secret_0123456789abcdef0123456789abcdef";

async fn make_test_service() -> Arc<RemoteAccessService> {
    let procfs = ProcFs::new();
    let mut ns = Namespace::new();
    ns.mount(
        "/proc",
        InProcessTransport::new(Arc::new(procfs.for_spawner(
            None,
            Namespace::new(),
            Credentials::system(),
        ))),
        Access::ReadWrite,
    );
    for exec in [REMOTE_ACCESS_EXECUTABLE, "/bin/alan-shell"] {
        ns.mount(
            exec,
            InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
            Access::ReadOnly,
        );
    }
    let live_ns = LiveNamespace::new(ns);
    let spawner = procfs.for_live_spawner(None, live_ns.clone(), Credentials::system());
    let (snapshot, generation) = live_ns.snapshot_with_generation();
    let fid = Fid::fresh();
    spawner
        .walk(Fid::ROOT, fid, &["clone".to_string()])
        .await
        .expect("walk /proc/clone");
    spawner
        .open(fid, OpenMode::ReadWrite)
        .await
        .expect("open /proc/clone");
    let pid: u64 = String::from_utf8(spawner.read(fid, 0, 64).await.expect("read pid"))
        .expect("utf8")
        .trim()
        .parse()
        .expect("numeric pid");
    let exec = ExecSpec {
        executable: REMOTE_ACCESS_EXECUTABLE.to_string(),
        args: Vec::new(),
        namespace: ExecNamespaceManifest::from_snapshot(&snapshot, generation),
        descriptors: BTreeMap::new(),
        link_parent: false,
    };
    spawner
        .write(fid, 0, &serde_json::to_vec(&exec).expect("encode exec"))
        .await
        .expect("write exec");
    spawner.clunk(fid).await.expect("commit service pid");

    let service = RemoteAccessService::new(procfs, live_ns, None, RemoteAccessConfig::default());
    service.set_service_pid(Pid::new(pid)).await;
    service.init_local_view().await;
    service
}

#[tokio::test]
async fn mobile_pairing_persists_owner_mobile_fields_with_0600_drops_peer_url_and_redacts_secrets()
{
    let host_dir = tempfile::tempdir().expect("host tempdir");
    let phone_dir = tempfile::tempdir().expect("phone tempdir");
    let mac_dir = tempfile::tempdir().expect("mac tempdir");
    let host_store =
        RemoteHostStore::from_root(host_dir.path().join("remote")).expect("host store");
    let phone_store =
        RemoteHostStore::from_root(phone_dir.path().join("remote")).expect("phone store");
    let mac_store = RemoteHostStore::from_root(mac_dir.path().join("remote")).expect("mac store");

    let service = make_test_service().await;

    let server = IrohRemoteServer::start(
        host_store.clone(),
        Arc::clone(&service),
        IrohTransportConfig {
            relay: IrohRelayConfig::Disabled,
            host_label: "studio-mac".to_string(),
            prevent_idle_sleep_on_ac: false,
        },
    )
    .await
    .expect("start server");

    // 1. Pair an iPhone using a host-authorized `owner_mobile` token (even if client supplies
    //    `wake_bridge_url`, host MUST NOT persist untrusted peer URL overrides).
    let mobile_token =
        server.issue_pairing_token_for_role(Duration::from_secs(60), None, PeerRole::OwnerMobile);
    let creds = MobilePairingCredentials {
        apns_token: TEST_APNS_TOKEN.to_string(),
        wake_secret: TEST_WAKE_SECRET.to_string(),
        wake_bridge_url: Some("https://wake.example.com/v1/wake".to_string()),
    };
    let creds_debug = format!("{creds:?}");
    assert!(!creds_debug.contains(TEST_APNS_TOKEN));
    assert!(!creds_debug.contains(TEST_WAKE_SECRET));

    IrohRemoteClient::pair_mobile_with_token(
        &phone_store,
        &mobile_token,
        "Morris iPhone",
        creds,
        IrohRelayConfig::Disabled,
        Duration::from_secs(5),
    )
    .await
    .expect("pair owner_mobile");

    // 2. Pair a standard Mac client (default `Standard` token).
    let mac_token = server.issue_pairing_token(Duration::from_secs(60), None);
    IrohRemoteClient::pair_with_token(
        &mac_store,
        &mac_token,
        "MacBook Air",
        IrohRelayConfig::Disabled,
        Duration::from_secs(5),
    )
    .await
    .expect("pair standard mac");

    // Verify Host Store file permissions are strictly 0600 and fields persisted accurately.
    let peers_path = host_store.root().join("peers.json");
    let mode = std::fs::metadata(&peers_path)
        .expect("peers.json metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        mode, 0o600,
        "peers.json containing wake_secret must be 0600"
    );

    let phone_record = host_store
        .find_peer("Morris iPhone")
        .expect("find phone")
        .expect("phone persisted");
    assert_eq!(phone_record.role, PeerRole::OwnerMobile);
    assert!(phone_record.is_owner_mobile());
    assert!(phone_record.has_mobile_wake_target());
    assert_eq!(phone_record.apns_token.as_deref(), Some(TEST_APNS_TOKEN));
    assert_eq!(phone_record.wake_secret.as_deref(), Some(TEST_WAKE_SECRET));
    assert!(
        phone_record.wake_bridge_url.is_none(),
        "host must not persist untrusted peer-supplied wake_bridge_url overrides"
    );

    // Debug and redacted() MUST never leak apns_token or wake_secret.
    let debug_str = format!("{phone_record:?}");
    assert!(!debug_str.contains(TEST_APNS_TOKEN));
    assert!(!debug_str.contains(TEST_WAKE_SECRET));
    let redacted = phone_record.redacted();
    assert!(redacted.apns_token.is_none());
    assert!(redacted.wake_secret.is_none());
    assert_eq!(redacted.role, PeerRole::OwnerMobile);

    // Standard Mac peer must NOT have owner_mobile authority.
    let mac_record = host_store
        .find_peer("MacBook Air")
        .expect("find mac")
        .expect("mac persisted");
    assert_eq!(mac_record.role, PeerRole::Standard);
    assert!(!mac_record.is_owner_mobile());
    assert!(!mac_record.has_mobile_wake_target());

    // 3. Verify `owner_mobile` role gating propagates into `RemotePeerProvenance` on `alan/ap/1`.
    let phone_attached = IrohRemoteClient::connect_peer(
        &phone_store,
        "studio-mac",
        IrohRelayConfig::Disabled,
        None,
        Duration::from_secs(5),
    )
    .await
    .expect("phone attach");
    phone_attached.disconnect().await;

    let mac_attached = IrohRemoteClient::connect_peer(
        &mac_store,
        "studio-mac",
        IrohRelayConfig::Disabled,
        None,
        Duration::from_secs(5),
    )
    .await
    .expect("mac attach");
    mac_attached.disconnect().await;

    let leases = service.list_leases().await;
    assert_eq!(leases.len(), 2);
    let phone_lease = leases
        .iter()
        .find(|l| l.device_label == "Morris iPhone")
        .expect("phone lease recorded");
    assert_eq!(phone_lease.role, PeerRole::OwnerMobile);
    assert!(phone_lease.role.can_resolve_human_only_yield());

    let mac_lease = leases
        .iter()
        .find(|l| l.device_label == "MacBook Air")
        .expect("mac lease recorded");
    assert_eq!(mac_lease.role, PeerRole::Standard);
    assert!(!mac_lease.role.can_resolve_human_only_yield());

    server.shutdown().await;
}

#[tokio::test]
async fn pairing_blocks_client_privilege_escalation_and_mismatched_roles() {
    let host_dir = tempfile::tempdir().expect("host tempdir");
    let attacker_dir = tempfile::tempdir().expect("attacker tempdir");
    let host_store =
        RemoteHostStore::from_root(host_dir.path().join("remote")).expect("host store");
    let attacker_store =
        RemoteHostStore::from_root(attacker_dir.path().join("remote")).expect("attacker store");
    let service = make_test_service().await;
    let server = IrohRemoteServer::start(
        host_store.clone(),
        service,
        IrohTransportConfig {
            relay: IrohRelayConfig::Disabled,
            host_label: "studio-mac".to_string(),
            prevent_idle_sleep_on_ac: false,
        },
    )
    .await
    .expect("start server");

    // 1. Standard token MUST reject client attempting to self-escalate to OwnerMobile.
    let std_tok_1 = server.issue_pairing_token(Duration::from_secs(60), None);
    let err_mob = IrohRemoteClient::pair_mobile_with_token(
        &attacker_store,
        &std_tok_1,
        "rogue-phone",
        MobilePairingCredentials {
            apns_token: TEST_APNS_TOKEN.to_string(),
            wake_secret: TEST_WAKE_SECRET.to_string(),
            wake_bridge_url: None,
        },
        IrohRelayConfig::Disabled,
        Duration::from_secs(5),
    )
    .await
    .expect_err("Standard token must reject OwnerMobile escalation");
    assert!(
        err_mob.to_string().contains("authorizes role `standard`"),
        "{err_mob}"
    );
    assert!(host_store.list_peers().expect("list").is_empty());

    // Failed escalation attempt consumes the single-use nonce (cannot be replayed as Standard).
    assert!(
        IrohRemoteClient::pair_with_token(
            &attacker_store,
            &std_tok_1,
            "replay-mac",
            IrohRelayConfig::Disabled,
            Duration::from_secs(5),
        )
        .await
        .is_err(),
        "rejected escalation token must remain consumed"
    );

    // 2. Standard token MUST reject client attempting to self-escalate to OwnerCompanion.
    let std_tok_2 = server.issue_pairing_token(Duration::from_secs(60), None);
    let err_comp = IrohRemoteClient::pair_companion_with_token(
        &attacker_store,
        &std_tok_2,
        "rogue-companion",
        IrohRelayConfig::Disabled,
        Duration::from_secs(5),
    )
    .await
    .expect_err("Standard token must reject OwnerCompanion escalation");
    assert!(
        err_comp.to_string().contains("authorizes role `standard`"),
        "{err_comp}"
    );
    assert!(host_store.list_peers().expect("list").is_empty());

    // 3. OwnerMobile token rejects OwnerCompanion and Standard; OwnerCompanion token accepts OwnerCompanion only.
    let mob_tok =
        server.issue_pairing_token_for_role(Duration::from_secs(60), None, PeerRole::OwnerMobile);
    assert!(
        IrohRemoteClient::pair_companion_with_token(
            &attacker_store,
            &mob_tok,
            "wrong-role",
            IrohRelayConfig::Disabled,
            Duration::from_secs(5),
        )
        .await
        .is_err()
    );
    let comp_tok = server.issue_pairing_token_for_role(
        Duration::from_secs(60),
        None,
        PeerRole::OwnerCompanion,
    );
    IrohRemoteClient::pair_companion_with_token(
        &attacker_store,
        &comp_tok,
        "authorized-companion",
        IrohRelayConfig::Disabled,
        Duration::from_secs(5),
    )
    .await
    .expect("OwnerCompanion token must accept OwnerCompanion peer");
    let persisted = host_store
        .find_peer("authorized-companion")
        .expect("find")
        .expect("persisted");
    assert_eq!(persisted.role, PeerRole::OwnerCompanion);

    server.shutdown().await;
}

#[test]
fn standard_peer_cannot_persist_mobile_wake_credentials() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = RemoteHostStore::from_root(dir.path().join("remote")).expect("store");
    let peer_id = iroh::SecretKey::generate().public().to_string();

    let bad = PairedPeerRecord {
        peer_id,
        device_label: "rogue-mac".to_string(),
        relay_url: None,
        direct_addrs: Vec::new(),
        paired_at: "1700000000Z".to_string(),
        last_seen_at: None,
        role: PeerRole::Standard,
        apns_token: Some(TEST_APNS_TOKEN.to_string()),
        wake_secret: Some(TEST_WAKE_SECRET.to_string()),
        wake_bridge_url: None,
    };
    assert!(
        store.upsert_peer(bad).is_err(),
        "Standard peer must not be allowed to store mobile wake credentials"
    );
}

#[tokio::test]
async fn non_test_build_rejects_loopback_http_wake_bridge_ssrf() {
    // In an integration test target, `alan_os_host` is compiled WITHOUT `#[cfg(test)]`,
    // proving production binaries strictly require HTTPS and reject loopback HTTP SSRF.
    for blocked in [
        "http://127.0.0.1:8080/v1/wake",
        "http://localhost:8080/v1/wake",
        "http://[::1]:8080/v1/wake",
        "http://169.254.169.254/latest/meta-data/",
        "https://user:pass@wake.example.com/v1/wake",
    ] {
        assert!(
            validate_wake_bridge_url(blocked).is_err(),
            "production validate_wake_bridge_url must reject `{blocked}`"
        );
    }
    assert!(validate_wake_bridge_url("https://wake.example.com/v1/wake").is_ok());

    let dir = tempfile::tempdir().expect("tempdir");
    let store = RemoteHostStore::from_root(dir.path().join("remote")).expect("store");
    let host_node_id = store.node_id().expect("node id").to_string();
    let mobile_peer_id = iroh::SecretKey::generate().public().to_string();
    store
        .upsert_peer(PairedPeerRecord {
            peer_id: mobile_peer_id,
            device_label: "iPhone".to_string(),
            relay_url: None,
            direct_addrs: Vec::new(),
            paired_at: "2026-12-22T00:00:00Z".to_string(),
            last_seen_at: None,
            role: PeerRole::OwnerMobile,
            apns_token: Some(TEST_APNS_TOKEN.to_string()),
            wake_secret: Some(TEST_WAKE_SECRET.to_string()),
            wake_bridge_url: None,
        })
        .expect("upsert");

    let dispatcher = HostWakeDispatcher::new(
        host_node_id,
        store,
        WakeDispatchConfig {
            enabled: true,
            default_bridge_url: "http://127.0.0.1:9/v1/wake".to_string(),
            ..WakeDispatchConfig::default()
        },
    )
    .expect("dispatcher");
    let outcome = dispatcher
        .dispatch(&WakeSignal::blocking_yield("req_ssrf_1").expect("id"))
        .await
        .expect("dispatch degrades gracefully");
    assert_eq!(outcome.sent, 0);
    assert_eq!(outcome.failed, 1);
}
