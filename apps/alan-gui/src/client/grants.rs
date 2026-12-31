//! Host Mount grant listing over `aP` and one-click revocation over the local Host command socket.
//!
//! Strictly observes namespace identities (`/mnt/...`), grant IDs, provenance, and owner PIDs —
//! never raw Host OS paths or private Host databases.

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

use super::{CONNECT_TIMEOUT, MAX_LOCAL_RESPONSE_BYTES, Session};
use crate::discovery::socket_path;

/// Provenance recorded by `HostMountService` on Workstream-lifecycle-bound JIT read-only leases.
pub const JIT_RO_LEASE_PROVENANCE: &str = "jit-ro-lease";

/// Structured active Host Mount grant observed over `aP` (`/mnt/host-mount/grants/<id>/record`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostMountGrantItem {
    pub id: String,
    pub label: String,
    pub namespace_path: String,
    pub access: String,
    pub provenance: String,
    pub owner_pid: Option<u64>,
}

impl HostMountGrantItem {
    pub fn is_jit_ro_lease(&self) -> bool {
        self.provenance == JIT_RO_LEASE_PROVENANCE
    }

    pub fn mode_badge(&self) -> &'static str {
        let access = Self::access_label(&self.access);
        if self.is_jit_ro_lease() && access == "RO" {
            "JIT RO"
        } else {
            access
        }
    }

    pub(crate) fn access_label(access: &str) -> &'static str {
        match access.trim().to_ascii_lowercase().as_str() {
            "rw" | "read_write" | "read-write" => "RW",
            "ro" | "read_only" | "read-only" => "RO",
            _ => "Unknown",
        }
    }

    pub fn owner_agent_path(&self) -> Option<String> {
        self.owner_pid.map(|pid| format!("/agent/{pid}"))
    }

    pub fn legacy_summary(&self) -> String {
        format!("{} · {}", self.namespace_path, self.access)
    }
}

#[derive(Deserialize)]
struct LocalControlResponse {
    boot_id: String,
    error: Option<String>,
}

pub(crate) fn parse_grant_record_bytes(
    fallback_id: &str,
    bytes: &[u8],
) -> Option<HostMountGrantItem> {
    let v = serde_json::from_slice::<Value>(bytes).ok()?;
    if v.get("active").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    let field = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let id = field("id")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_id.to_string());
    let label = field("label").unwrap_or_else(|| id.clone());
    let namespace_path = field("namespace_path").unwrap_or_else(|| id.clone());
    let access = field("access").unwrap_or_else(|| "unknown".into());
    let provenance = field("provenance").unwrap_or_default();
    let owner_pid = v.get("owner_pid").and_then(Value::as_u64);
    Some(HostMountGrantItem {
        id,
        label,
        namespace_path,
        access,
        provenance,
        owner_pid,
    })
}

impl Session {
    /// Visible active Host Mount grants as namespace identity only, never raw Host paths.
    pub(super) async fn grant_items(&self) -> Vec<HostMountGrantItem> {
        let Ok(ids) = self.shell.ls("/mnt/host-mount/grants").await else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for id in ids
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .take(64)
        {
            let path = format!("/mnt/host-mount/grants/{id}/record");
            let Ok(bytes) = self.shell.cat(&path).await else {
                continue;
            };
            if let Some(item) = parse_grant_record_bytes(id, &bytes) {
                out.push(item);
            }
        }
        out
    }

    async fn call_local_host_control(&self, req: Value, op_label: &str) -> Result<()> {
        let req_bytes = serde_json::to_vec(&req)?;
        let sock_path = socket_path(&self.runtime_dir);
        let resp: LocalControlResponse = tokio::time::timeout(CONNECT_TIMEOUT, async {
            let mut stream = UnixStream::connect(&sock_path)
                .await
                .with_context(|| format!("connect to Host socket for {op_label}"))?;
            stream.write_u32(req_bytes.len() as u32).await?;
            stream.write_all(&req_bytes).await?;
            let len = stream.read_u32().await? as usize;
            ensure!(
                len <= MAX_LOCAL_RESPONSE_BYTES,
                "Host {op_label} response too large"
            );
            let mut buf = vec![0u8; len];
            stream.read_exact(&mut buf).await?;
            serde_json::from_slice(&buf).with_context(|| format!("decode Host {op_label} response"))
        })
        .await
        .with_context(|| format!("timed out waiting for Host {op_label}"))??;

        ensure!(
            resp.boot_id == self.boot_id,
            "Host {op_label} response belongs to another boot"
        );
        if let Some(err) = resp.error {
            bail!("{err}");
        }
        Ok(())
    }

    /// Revoke an active Host Mount grant (including JIT Read-Only Leases) through the Host
    /// command socket (`LocalRequest::RevokeHostMount`).
    pub async fn revoke_host_mount(&self, grant_id: &str) -> Result<()> {
        ensure!(!grant_id.trim().is_empty(), "grant id cannot be empty");
        self.call_local_host_control(
            serde_json::json!({
                "op": "revoke_host_mount",
                "grant_id": grant_id,
            }),
            "revocation",
        )
        .await
    }

    /// Authenticate and release an active `/mnt/browser` human takeover lock through the Host
    /// command socket (`LocalRequest::ReleaseBrowserTakeover`).
    pub async fn release_browser_takeover(&self, tab_id: &str) -> Result<()> {
        ensure!(
            crate::browser::valid_tab_id(tab_id),
            "invalid browser tab id `{tab_id}`"
        );
        self.call_local_host_control(
            serde_json::json!({
                "op": "release_browser_takeover",
                "tab_id": tab_id,
            }),
            "browser takeover release",
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_ap::{FileKind, InProcessTransport, reference::MemFs};
    use alan_shell::Shell;
    use std::sync::Arc;
    use tokio::net::UnixListener;

    #[test]
    fn parses_active_jit_lease_and_skips_revoked_grants() {
        let jit = serde_json::to_vec(&serde_json::json!({
            "id": "hm-9",
            "label": "alpha",
            "namespace_path": "/mnt/workstation/Developer/alpha",
            "access": "read_only",
            "provenance": "jit-ro-lease",
            "active": true,
            "owner_pid": 42
        }))
        .unwrap();
        let item = parse_grant_record_bytes("hm-9", &jit).unwrap();
        assert!(item.is_jit_ro_lease());
        assert_eq!(item.mode_badge(), "JIT RO");
        assert_eq!(item.owner_agent_path().as_deref(), Some("/agent/42"));
        assert_eq!(item.namespace_path, "/mnt/workstation/Developer/alpha");

        let incomplete =
            parse_grant_record_bytes("hm-11", br#"{"provenance":"jit-ro-lease"}"#).unwrap();
        assert_eq!(incomplete.mode_badge(), "Unknown");

        let revoked = serde_json::to_vec(&serde_json::json!({
            "id": "hm-10",
            "label": "beta",
            "namespace_path": "/mnt/workstation/Developer/beta",
            "access": "read_only",
            "provenance": "jit-ro-lease",
            "active": false,
            "owner_pid": 42
        }))
        .unwrap();
        assert!(parse_grant_record_bytes("hm-10", &revoked).is_none());
    }

    #[tokio::test]
    async fn revoke_host_mount_sends_framed_local_request_and_checks_boot_id() {
        let short_id = &crate::client::fresh_uuid_v4()[..8];
        let dir = std::path::PathBuf::from("/tmp").join(format!("alan-g-{short_id}"));
        let sock = socket_path(&dir);
        if let Some(parent) = sock.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let listener = UnixListener::bind(&sock).unwrap();
        let boot_id = "boot-test-123".to_string();
        let server_boot = boot_id.clone();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let len = stream.read_u32().await.unwrap() as usize;
            let mut req_buf = vec![0u8; len];
            stream.read_exact(&mut req_buf).await.unwrap();
            let req: Value = serde_json::from_slice(&req_buf).unwrap();
            assert_eq!(req["op"], "revoke_host_mount");
            assert_eq!(req["grant_id"], "hm-9");
            let resp = serde_json::to_vec(&serde_json::json!({
                "boot_id": server_boot,
                "error": null
            }))
            .unwrap();
            stream.write_u32(resp.len() as u32).await.unwrap();
            stream.write_all(&resp).await.unwrap();
        });

        let fs = Arc::new(MemFs::writable());
        let _ = FileKind::Dir;
        let session = Session {
            shell: Shell::new(InProcessTransport::new(fs)),
            boot_id,
            runtime_dir: dir.clone(),
        };
        session.revoke_host_mount("hm-9").await.unwrap();
        server.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn release_browser_takeover_rejects_invalid_tab_id_before_dialing() {
        let fs = Arc::new(MemFs::writable());
        let session = Session {
            shell: Shell::new(InProcessTransport::new(fs)),
            boot_id: "boot-invalid-tab".into(),
            runtime_dir: std::path::PathBuf::from("/tmp/nonexistent-alan-runtime"),
        };
        for bad in ["", "tab 1", "../escape", "tab/1"] {
            let err = session.release_browser_takeover(bad).await.unwrap_err();
            assert!(
                err.to_string().contains("invalid browser tab id"),
                "expected validation failure for `{bad}`, got {err:#}"
            );
        }
    }
}
