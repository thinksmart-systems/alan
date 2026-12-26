use super::super::store::{PairedPeerRecord, RemoteHostConfig};
use super::*;

fn capability() -> String {
    format!("wk1.{}.{}", "n".repeat(16), "m".repeat(43))
}

const PAIR: &str = "2026-12-26T00:00:00Z";

fn enabled() -> RemoteHostConfig {
    RemoteHostConfig {
        wake_notifications_enabled: true,
        ..Default::default()
    }
}

fn setup() -> Result<(
    tempfile::TempDir,
    RemoteHostStore,
    RemotePeerProvenance,
    PairedPeerRecord,
)> {
    let dir = tempfile::tempdir()?;
    let store = RemoteHostStore::from_root(dir.path().join("remote"))?;
    let peer = RemotePeerProvenance {
        peer_id: iroh::SecretKey::generate().public().to_string(),
        device_label: "Phone".into(),
        transport_path: "direct".into(),
        role: PeerRole::OwnerMobile,
    };
    let record = PairedPeerRecord {
        peer_id: peer.peer_id.clone(),
        device_label: peer.device_label.clone(),
        relay_url: None,
        direct_addrs: vec!["127.0.0.1:1234".into()],
        paired_at: PAIR.into(),
        last_seen_at: None,
        role: peer.role,
        apns_token: None,
        wake_secret: None,
        wake_bridge_url: Some("https://ignored.invalid/v1/wake".into()),
    };
    store.save_config(&enabled())?;
    store.upsert_peer(record.clone())?;
    Ok((dir, store, peer, record))
}

async fn unexpected(_: &str) -> Result<String> {
    panic!("must not request a new capability")
}

#[tokio::test]
async fn paired_phone_can_register_and_rotate_without_overwriting_a_concurrent_touch() -> Result<()>
{
    let (_dir, store, peer, mut record) = setup()?;
    let token = "AF".repeat(32);
    register_with(&store, &peer, PAIR, &token, async |t| {
        assert_eq!(t, token.to_lowercase());
        store.touch_peer(&peer.peer_id, "newer".into())?;
        Ok(capability())
    })
    .await?;
    record.last_seen_at = Some("newer".into());
    record.apns_token = Some(token.to_lowercase());
    record.wake_secret = Some(capability());
    register_with(&store, &peer, PAIR, &token, unexpected).await?;
    assert_eq!(store.list_peers()?, [record.clone()]);

    let next = "ab".repeat(32);
    assert!(
        register_with(&store, &peer, PAIR, &next, async |_| anyhow::bail!(
            "offline"
        ))
        .await
        .is_err()
    );
    assert!(
        register_with(&store, &peer, PAIR, &next, async |_| Ok("wk1.wrong".into()))
            .await
            .is_err()
    );
    assert_eq!(store.list_peers()?, [record.clone()]);
    register_with(&store, &peer, PAIR, &next, async |_| Ok(capability())).await?;
    record.apns_token = Some(next);
    assert_eq!(store.list_peers()?, [record]);
    Ok(())
}

#[tokio::test]
async fn invalid_token_wrong_identity_role_or_config_never_contact_bridge() -> Result<()> {
    let (_dir, store, mut peer, mut record) = setup()?;
    let token = "ae".repeat(32);
    for invalid in [
        "bad".into(),
        "g".repeat(64),
        "a".repeat(65),
        format!("{token} https://ignored.invalid"),
    ] {
        assert!(
            register_with(&store, &peer, PAIR, &invalid, unexpected)
                .await
                .is_err()
        );
    }
    peer.role = PeerRole::Standard;
    assert!(
        register_with(&store, &peer, PAIR, &token, unexpected)
            .await
            .is_err()
    );
    peer.role = PeerRole::OwnerMobile;
    for cfg in [
        RemoteHostConfig::default(),
        RemoteHostConfig {
            wake_bridge_url: Some("https://custom.invalid/v1/wake".into()),
            ..enabled()
        },
    ] {
        store.save_config(&cfg)?;
        assert!(
            register_with(&store, &peer, PAIR, &token, unexpected)
                .await
                .is_err()
        );
    }
    store.save_config(&enabled())?;
    record.role = PeerRole::OwnerCompanion;
    record.wake_bridge_url = None;
    store.upsert_peer(record.clone())?;
    assert!(
        register_with(&store, &peer, PAIR, &token, unexpected)
            .await
            .is_err()
    );
    store.remove_peer(&peer.peer_id)?;
    record.role = PeerRole::OwnerMobile;
    record.device_label = peer.peer_id.clone();
    record.peer_id = iroh::SecretKey::generate().public().to_string();
    store.upsert_peer(record)?;
    assert!(
        register_with(&store, &peer, PAIR, &token, unexpected)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn revoked_replaced_or_disabled_while_minting_cannot_commit() -> Result<()> {
    let (_dir, store, peer, mut record) = setup()?;
    let token = "ab".repeat(32);
    assert!(
        register_with(&store, &peer, PAIR, &token, async |_| {
            store.remove_peer(&peer.peer_id)?;
            Ok(capability())
        })
        .await
        .is_err()
    );
    assert!(store.list_peers()?.is_empty());
    store.upsert_peer(record.clone())?;
    assert!(
        register_with(&store, &peer, PAIR, &token, async |_| {
            store.save_config(&RemoteHostConfig::default())?;
            Ok(capability())
        })
        .await
        .is_err()
    );
    assert_eq!(store.list_peers()?, [record.clone()]);
    store.save_config(&enabled())?;
    assert!(
        register_with(&store, &peer, PAIR, &token, async |_| {
            record.paired_at = "new pairing".into();
            store.upsert_peer(record.clone())?;
            Ok(capability())
        })
        .await
        .is_err()
    );
    assert_eq!(store.list_peers()?, [record]);
    Ok(())
}

#[test]
fn registration_file_requires_private_regular_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("fixture");
    std::fs::write(&path, "test only")?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    assert_eq!(read_private_secret(&path)?, "test only");
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&path, &link)?;
    assert!(read_private_secret(&link).is_err());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640))?;
    assert!(read_private_secret(&path).is_err());
    Ok(())
}

#[test]
fn systemd_acl_mode_is_limited_to_this_units_root_owned_mount() {
    let dir = Path::new("/run/credentials/alan-workstation.service");
    let path = dir.join("alan-wake-register");
    assert!(is_service_credential(&path, Some(dir), 0, 0, 0o440));
    assert!(!is_service_credential(&path, None, 0, 0, 0o440));
    assert!(!is_service_credential(&path, Some(dir), 1, 0, 0o440));
    assert!(!is_service_credential(&path, Some(dir), 0, 1, 0o440));
    assert!(!is_service_credential(&path, Some(dir), 0, 0, 0o444));
    let other = Path::new("/tmp/alan-wake-register");
    assert!(!is_service_credential(other, Some(dir), 0, 0, 0o440));
    assert!(!is_service_credential(other, other.parent(), 0, 0, 0o440));
    assert!(!is_service_credential(
        &dir.join("other"),
        Some(dir),
        0,
        0,
        0o440
    ));
}
