//! Bounded, zero-secret JSONL audit log for ChatGPT OAuth refresh outcomes.
//!
//! Records every locked refresh attempt under `<host_store_dir>/auth-refresh-audit.jsonl`
//! with mode `0600` and `O_NOFOLLOW` so any future `invalid_grant` or stale-binary rotation
//! race is immediately diagnosable without ever writing tokens, PII, or raw HTTP bodies.

use crate::storage::AuthStorage;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

/// Audit log filename stored alongside `auth.json` inside Host Store.
pub const AUTH_REFRESH_AUDIT_FILE_NAME: &str = "auth-refresh-audit.jsonl";
const AUTH_REFRESH_AUDIT_LOCK_NAME: &str = "auth-refresh-audit.lock";
pub(crate) const MAX_AUDIT_FILE_BYTES: u64 = 256 * 1024;

/// One strictly secret-free audit record for a locked ChatGPT refresh attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatgptRefreshAuditEntry {
    pub ts: String,
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe: Option<String>,
    pub pkg_version: String,
    pub credential_id: String,
    pub mode: String,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_error: Option<String>,
    pub duration_ms: u64,
}

/// Allowlist of safe OAuth error codes permitted in audit records (never raw HTTP descriptions).
pub(super) fn allowlisted_oauth_error_code(raw: &str) -> Option<&'static str> {
    match raw {
        "invalid_grant" => Some("invalid_grant"),
        "refresh_token_expired" => Some("refresh_token_expired"),
        "refresh_token_reused" => Some("refresh_token_reused"),
        "refresh_token_revoked" => Some("refresh_token_revoked"),
        "refresh_token_invalidated" => Some("refresh_token_invalidated"),
        "temporarily_unavailable" => Some("temporarily_unavailable"),
        "server_error" => Some("server_error"),
        "invalid_client" => Some("invalid_client"),
        "invalid_request" => Some("invalid_request"),
        "invalid_scope" => Some("invalid_scope"),
        "invalid_target" => Some("invalid_target"),
        _ => None,
    }
}

/// Best-effort append of one audit entry; I/O failures never abort a token refresh.
pub(super) fn append_refresh_audit_best_effort(
    storage: &AuthStorage,
    entry: &ChatgptRefreshAuditEntry,
) {
    if let Err(error) = append_refresh_audit_with_limit(storage, entry, MAX_AUDIT_FILE_BYTES) {
        tracing::debug!(%error, "failed to record ChatGPT refresh audit entry");
    }
}

pub(crate) fn append_refresh_audit_with_limit(
    storage: &AuthStorage,
    entry: &ChatgptRefreshAuditEntry,
    max_bytes: u64,
) -> io::Result<()> {
    let _lock = storage.lock(AUTH_REFRESH_AUDIT_LOCK_NAME)?;
    let root_dir = storage.resolve_root_dir_path()?;
    fs::create_dir_all(&root_dir)?;
    let root_dir = fs::canonicalize(&root_dir)?;
    let audit_path = root_dir.join(AUTH_REFRESH_AUDIT_FILE_NAME);
    reject_symlink_or_non_file(&audit_path)?;

    let mut line = serde_json::to_vec(entry).map_err(io::Error::other)?;
    line.push(b'\n');

    let mut file = open_audit_for_append(&audit_path)?;
    let existing_len = file.metadata()?.len();
    if existing_len.saturating_add(line.len() as u64) <= max_bytes {
        file.write_all(&line)?;
        file.flush()?;
        return Ok(());
    }
    drop(file);

    // Bounded trim/rotation: keep complete trailing JSONL lines within half of `max_bytes`.
    let existing = read_audit_bytes_nofollow(&audit_path)?;
    let budget = (max_bytes as usize)
        .saturating_sub(line.len())
        .min((max_bytes as usize) / 2);
    let retained = retain_trailing_jsonl(&existing, budget);

    let mut staged = tempfile::NamedTempFile::new_in(&root_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(staged.path(), fs::Permissions::from_mode(0o600))?;
    }
    if !retained.is_empty() {
        staged.write_all(retained)?;
    }
    staged.write_all(&line)?;
    staged.as_file().sync_all()?;

    // Re-check before atomic rename so a symlink swapped in is never replaced silently.
    reject_symlink_or_non_file(&audit_path)?;
    staged.persist(&audit_path).map_err(|err| err.error)?;
    Ok(())
}

/// Read the most recent audit record for `credential_id` (or newest overall if `None`).
pub fn read_latest_chatgpt_refresh_audit(
    storage_path: &Path,
    credential_id: Option<&str>,
) -> Option<ChatgptRefreshAuditEntry> {
    let storage = AuthStorage::new(storage_path.to_path_buf()).ok()?;
    let root_dir = storage.resolve_root_dir_path().ok()?;
    let audit_path = root_dir.join(AUTH_REFRESH_AUDIT_FILE_NAME);
    reject_symlink_or_non_file(&audit_path).ok()?;
    let raw = read_audit_bytes_nofollow(&audit_path).ok()?;
    let text = String::from_utf8_lossy(&raw);
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<ChatgptRefreshAuditEntry>(trimmed) else {
            continue;
        };
        if credential_id.is_none_or(|id| entry.credential_id == id) {
            return Some(entry);
        }
    }
    None
}

fn reject_symlink_or_non_file(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(io::Error::other(
                    "auth refresh audit log must be a regular non-symlink file",
                ));
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn open_audit_for_append(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(
            "auth refresh audit log is not a regular file",
        ));
    }
    Ok(file)
}

fn read_audit_bytes_nofollow(path: &Path) -> io::Result<Vec<u8>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other(
            "auth refresh audit log is not a regular file",
        ));
    }
    let mut buf = Vec::new();
    // Cap read to avoid unbounded allocation if an external writer inflated the file.
    let cap = (MAX_AUDIT_FILE_BYTES as usize).saturating_mul(2);
    Read::by_ref(&mut file)
        .take(cap as u64)
        .read_to_end(&mut buf)?;
    Ok(buf)
}

fn retain_trailing_jsonl(existing: &[u8], max_bytes: usize) -> &[u8] {
    if max_bytes == 0 || existing.is_empty() {
        return &[];
    }
    if existing.len() <= max_bytes {
        return existing;
    }
    let start = existing.len() - max_bytes;
    match existing[start..].iter().position(|b| *b == b'\n') {
        Some(offset) if start + offset + 1 < existing.len() => &existing[start + offset + 1..],
        _ => &[],
    }
}
