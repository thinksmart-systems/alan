//! Refresh a paired iPhone's APNs destination without disclosing the host's
//! registration credential or granting pairing rights on the registration stream.

use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::Duration;

use alan_service_manager::RemotePeerProvenance;
use anyhow::{Result, ensure};
use serde::Deserialize;

use super::store::{PeerRole, RemoteHostStore, validate_apns_token, validate_wake_secret};
use super::wake::DEFAULT_WAKE_BRIDGE_URL;

const REGISTER_TIMEOUT: Duration = Duration::from_secs(6);

pub(super) async fn register(
    store: &RemoteHostStore,
    peer: &RemotePeerProvenance,
    paired_at: &str,
    token: &str,
) -> &'static [u8] {
    // Keep the bridge response, errors, credentials and token out of the wire
    // response and out of the generic aP stream error logger.
    match register_with(store, peer, paired_at, token, provision).await {
        Ok(()) => b"ok\n",
        Err(_) => b"err wake_unavailable\n",
    }
}

async fn register_with(
    store: &RemoteHostStore,
    peer: &RemotePeerProvenance,
    paired_at: &str,
    token: &str,
    mint: impl AsyncFnOnce(&str) -> Result<String>,
) -> Result<()> {
    ensure!(peer.role == PeerRole::OwnerMobile, "not a mobile owner");
    validate_apns_token(token)?;
    ensure!(
        token.trim() == token && token.len().is_multiple_of(2),
        "invalid device token"
    );
    let _guard = tokio::time::timeout(REGISTER_TIMEOUT, store.wake_registration.lock()).await?;
    let before = {
        let store = store.clone();
        let id = peer.peer_id.clone();
        let paired_at = paired_at.to_owned();
        tokio::task::spawn_blocking(move || store.mobile_wake_snapshot(&id, &paired_at)).await??
    };
    if before
        .apns_token
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case(token))
        && before.wake_secret.as_deref().is_some_and(valid_capability)
    {
        return Ok(());
    }
    let token = token.to_ascii_lowercase();
    let secret = mint(&token).await?;
    ensure!(valid_capability(&secret), "invalid wake capability");
    let store = store.clone();
    tokio::task::spawn_blocking(move || store.commit_mobile_wake(before, token, secret)).await?
}

fn valid_capability(value: &str) -> bool {
    let mut parts = value.split('.');
    let (Some("wk1"), Some(nonce), Some(mac), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    (16..=64).contains(&nonce.len())
        && mac.len() == 43
        && nonce
            .bytes()
            .chain(mac.bytes())
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

// A systemd LoadCredentialEncrypted mount can report 0440 because its
// POSIX ACL grants the service user read access. Never extend that exception
// to an arbitrary file outside this unit's credential directory.
fn is_service_credential(
    path: &Path,
    directory: Option<&Path>,
    uid: u32,
    gid: u32,
    mode: u32,
) -> bool {
    let Some(dir) = directory else {
        return false;
    };
    uid == 0
        && gid == 0
        && mode == 0o440
        && dir.parent() == Some(Path::new("/run/credentials"))
        && path == dir.join("alan-wake-register")
}

fn read_private_secret(path: &Path) -> Result<String> {
    ensure!(path.is_absolute(), "absolute credential path required");
    let file = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    let mode = metadata.permissions().mode() & 0o777;
    let directory = std::env::var_os("CREDENTIALS_DIRECTORY");
    ensure!(
        metadata.is_file()
            && (mode & 0o077 == 0
                || is_service_credential(
                    path,
                    directory.as_deref().map(Path::new),
                    metadata.uid(),
                    metadata.gid(),
                    mode,
                )),
        "private credential file required"
    );
    let mut value = String::new();
    file.take(513).read_to_string(&mut value)?;
    ensure!(value.len() <= 512, "invalid credential length");
    Ok(value)
}

fn register_secret() -> Result<String> {
    // Prefer a service-manager credential file. A misconfigured file fails
    // closed even if an environment fallback also happens to be present.
    let value = match std::env::var_os("ALAN_WAKE_REGISTER_SECRET_FILE") {
        Some(path) => read_private_secret(Path::new(&path))?,
        None => std::env::var("ALAN_WAKE_REGISTER_SECRET")?,
    };
    validate_wake_secret(&value)?;
    Ok(value.trim().to_owned())
}

async fn provision(token: &str) -> Result<String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Registration {
        wake_secret: String,
    }

    let secret = tokio::task::spawn_blocking(register_secret).await??;
    // Never construct this URL from a peer or even a host bridge override.
    let url = reqwest::Url::parse(DEFAULT_WAKE_BRIDGE_URL)?.join("/v1/register")?;
    let mut response = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REGISTER_TIMEOUT)
        .build()?
        .post(url)
        .bearer_auth(secret)
        .json(&serde_json::json!({ "apns_token": token }))
        .send()
        .await?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "wake registration failed"
    );
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            body.len() + chunk.len() <= 1024,
            "oversized registration response"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice::<Registration>(&body)?.wake_secret)
}

#[cfg(test)]
#[path = "wake_register_tests.rs"]
mod tests;
