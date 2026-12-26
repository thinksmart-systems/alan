//! Default opt-in `nsh-agent/0.3` discovery directories for ThinkSmart apps.
//!
//! Only returns concrete app runtime directories that currently exist on disk
//! (never granting `$HOME` or `~/Library` itself, and rejecting symlinks that
//! resolve to broad or sensitive roots).

use std::path::{Path, PathBuf};

#[cfg(unix)]
use alan_ap::ErrorCode;
use alan_hostfs::component_matches;
#[cfg(unix)]
use serde::Deserialize;
#[cfg(unix)]
use tokio::net::UnixStream;

use super::nsh_bridge::NshBridgeEndpoint;
#[cfg(unix)]
use super::types::{DesktopBackendError, NSH_AGENT_PROTOCOL_PREFIX};

/// Flexible wire schema accepting both `Alan.app` (`app_id`, `socket`, `uid`, `boot_id`)
/// and `nsh-ui-sdk` (`app`, `socketPath`, `instanceId`, optional `uid`) `app.json` manifests.
#[cfg(unix)]
#[derive(Debug, Deserialize)]
struct RawAppDiscoveryManifest {
    #[serde(default)]
    app_id: Option<String>,
    #[serde(default)]
    app: Option<String>,
    protocol: String,
    pid: u32,
    #[serde(default)]
    uid: Option<u32>,
    #[serde(default)]
    boot_id: Option<String>,
    #[serde(default, rename = "instanceId")]
    instance_id: Option<String>,
    #[serde(default)]
    socket: Option<PathBuf>,
    #[serde(default, rename = "socketPath")]
    socket_path: Option<PathBuf>,
}

#[cfg(unix)]
pub(super) fn verify_unix_socket_path_same_uid(
    socket_path: &Path,
) -> Result<(), DesktopBackendError> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    let sock_meta = std::fs::symlink_metadata(socket_path).map_err(|err| {
        DesktopBackendError::new(
            ErrorCode::NoAccess,
            format!(
                "inspect nsh-agent/0.3 socket `{}`: {err}",
                socket_path.display()
            ),
        )
    })?;
    if !sock_meta.file_type().is_socket() {
        return Err(DesktopBackendError::new(
            ErrorCode::NoAccess,
            format!(
                "refusing non-socket or symlinked nsh-agent/0.3 path `{}`",
                socket_path.display()
            ),
        ));
    }
    let euid = current_euid();
    if sock_meta.uid() != euid {
        return Err(DesktopBackendError::new(
            ErrorCode::NoAccess,
            format!(
                "refusing nsh-agent/0.3 socket `{}` owned by UID {} (expected {euid})",
                socket_path.display(),
                sock_meta.uid()
            ),
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn verify_unix_stream_peer_uid(
    socket_path: &Path,
    stream: &UnixStream,
) -> Result<(), DesktopBackendError> {
    let peer = stream.peer_cred().map_err(|err| {
        DesktopBackendError::new(
            ErrorCode::NoAccess,
            format!(
                "read peer credentials on nsh-agent/0.3 socket `{}`: {err}",
                socket_path.display()
            ),
        )
    })?;
    let euid = current_euid();
    if peer.uid() != euid {
        return Err(DesktopBackendError::new(
            ErrorCode::NoAccess,
            format!(
                "refusing nsh-agent/0.3 peer UID {} on `{}` (expected {euid})",
                peer.uid(),
                socket_path.display()
            ),
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn read_verified_app_manifest(path: &Path) -> Option<NshBridgeEndpoint> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let euid = current_euid();
    if meta.uid() != euid {
        return None;
    }
    let raw = std::fs::read(path).ok()?;
    let doc: RawAppDiscoveryManifest = serde_json::from_slice(&raw).ok()?;
    if doc.uid.is_some_and(|manifest_uid| manifest_uid != euid)
        || !doc.protocol.starts_with(NSH_AGENT_PROTOCOL_PREFIX)
        || !is_pid_alive(doc.pid)
    {
        return None;
    }
    let app_id = doc
        .app_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| doc.app.as_deref().map(str::trim).filter(|s| !s.is_empty()))?
        .to_string();
    let socket_primary = doc.socket.filter(|p| !p.as_os_str().is_empty());
    let socket_alt = doc.socket_path.filter(|p| !p.as_os_str().is_empty());
    let socket = match (socket_primary, socket_alt) {
        (Some(primary), Some(alt)) => {
            if primary != alt {
                return None;
            }
            primary
        }
        (Some(path), None) | (None, Some(path)) => path,
        (None, None) => return None,
    };
    let sock_meta = std::fs::symlink_metadata(&socket).ok()?;
    if !sock_meta.file_type().is_socket() || sock_meta.uid() != euid {
        return None;
    }
    let boot_id = doc
        .boot_id
        .filter(|s| !s.is_empty())
        .or_else(|| doc.instance_id.filter(|s| !s.is_empty()));
    Some(NshBridgeEndpoint {
        app_id,
        protocol: doc.protocol,
        socket_path: socket,
        pid: Some(doc.pid),
        boot_id,
    })
}

#[cfg(unix)]
#[allow(
    unsafe_code,
    reason = "POSIX kill(pid, 0) checks liveness without spawning /bin/kill"
)]
fn is_pid_alive(pid: u32) -> bool {
    let Ok(raw_pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if raw_pid <= 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    // SAFETY: signal 0 only checks process existence/permission without delivering a signal.
    let rc = unsafe { libc::kill(raw_pid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
pub(super) fn read_verified_app_manifest(_path: &Path) -> Option<NshBridgeEndpoint> {
    None
}

#[cfg(unix)]
#[allow(
    unsafe_code,
    reason = "POSIX geteuid() reads the current process effective UID without spawning `id -u`"
)]
fn current_euid() -> u32 {
    // SAFETY: `geteuid` is always safe and cannot fail.
    unsafe { libc::geteuid() }
}

/// Resolve default opt-in `nsh-agent/0.3` discovery directories from the
/// current process environment, returning only existing directories.
pub fn default_nsh_discovery_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from);
    let xdg_runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from);
    let xdg_data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from);
    default_nsh_discovery_dirs_for_env(
        home.as_deref(),
        xdg_runtime_dir.as_deref(),
        xdg_data_home.as_deref(),
    )
}

/// Resolve default opt-in `nsh-agent/0.3` discovery directories for explicit
/// environment roots (returning only existing safe directories).
pub fn default_nsh_discovery_dirs_for_env(
    home: Option<&Path>,
    xdg_runtime_dir: Option<&Path>,
    xdg_data_home: Option<&Path>,
) -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let _ = (xdg_runtime_dir, xdg_data_home);
        macos_nsh_discovery_dirs_for_home(home)
    }
    #[cfg(not(target_os = "macos"))]
    {
        linux_nsh_discovery_dirs_for_env(home, xdg_runtime_dir, xdg_data_home)
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn macos_nsh_discovery_dirs_for_home(home: Option<&Path>) -> Vec<PathBuf> {
    let Some(home) = home else {
        return Vec::new();
    };
    let app_support = home.join("Library").join("Application Support");
    let candidates = [
        app_support.join("Alan"),
        app_support.join("M3"),
        app_support.join("app.slowpage.reader"),
        home.join("Library")
            .join("Caches")
            .join("Cadio")
            .join("run"),
    ];
    filter_existing_safe_discovery_dirs(&candidates, Some(home))
}

#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn linux_nsh_discovery_dirs_for_env(
    home: Option<&Path>,
    xdg_runtime_dir: Option<&Path>,
    xdg_data_home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(rt) = xdg_runtime_dir.filter(|p| p.is_absolute()) {
        candidates.push(rt.join("nsh-agent"));
        candidates.push(rt.join("alan"));
    }
    let data_home = xdg_data_home
        .filter(|p| p.is_absolute())
        .map(Path::to_path_buf)
        .or_else(|| home.map(|h| h.join(".local").join("share")));
    if let Some(data) = data_home {
        for app in ["alan", "m3", "slowpage", "cadio"] {
            candidates.push(data.join(app));
        }
    }
    filter_existing_safe_discovery_dirs(&candidates, home)
}

fn filter_existing_safe_discovery_dirs(
    candidates: &[PathBuf],
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let canonical_home = home.map(|h| std::fs::canonicalize(h).unwrap_or_else(|_| h.to_path_buf()));
    let mut out = Vec::new();
    for candidate in candidates {
        let Ok(meta) = std::fs::symlink_metadata(candidate) else {
            continue;
        };
        if !meta.file_type().is_dir() {
            // Reject missing paths, non-directories, and symlinks pointing elsewhere.
            continue;
        }
        let Ok(canonical) = std::fs::canonicalize(candidate) else {
            continue;
        };
        if !canonical.is_dir()
            || is_broad_or_sensitive_discovery_root(&canonical, canonical_home.as_deref())
        {
            continue;
        }
        if !out.contains(&canonical) {
            out.push(canonical);
        }
    }
    out
}

fn is_broad_or_sensitive_discovery_root(canonical: &Path, canonical_home: Option<&Path>) -> bool {
    if canonical == Path::new("/") {
        return true;
    }
    let Some(home) = canonical_home else {
        return false;
    };
    if canonical == home {
        return true;
    }
    let Ok(rel) = canonical.strip_prefix(home) else {
        return false;
    };
    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        return true;
    }
    if component_matches("Library", &parts[0]) {
        // Never allow `~/Library`, `~/Library/Application Support`, `~/Library/Caches`,
        // or sensitive `~/Library` subtrees.
        if parts.len() < 3 {
            return true;
        }
        if !component_matches("Application Support", &parts[1])
            && !component_matches("Caches", &parts[1])
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_and_linux_default_discovery_dirs_include_only_existing_safe_app_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(tmp.path()).unwrap();

        // Initially empty -> discovers nothing (never returns `~/Library`).
        assert!(macos_nsh_discovery_dirs_for_home(Some(&home)).is_empty());

        let alan_dir = home.join("Library/Application Support/Alan");
        let slowpage_dir = home.join("Library/Application Support/app.slowpage.reader");
        let cadio_dir = home.join("Library/Caches/Cadio/run");
        std::fs::create_dir_all(&alan_dir).unwrap();
        std::fs::create_dir_all(&slowpage_dir).unwrap();
        std::fs::create_dir_all(&cadio_dir).unwrap();
        // M3 intentionally absent to verify nonexistent dirs are skipped.

        let mac_dirs = macos_nsh_discovery_dirs_for_home(Some(&home));
        assert_eq!(mac_dirs, vec![alan_dir, slowpage_dir, cadio_dir]);
        assert!(!mac_dirs.contains(&home.join("Library")));

        // Symlinked app dir pointing to ~/Library/Keychains must be skipped fail-closed.
        #[cfg(unix)]
        {
            std::fs::create_dir_all(home.join("Library/Keychains")).unwrap();
            std::os::unix::fs::symlink(
                home.join("Library/Keychains"),
                home.join("Library/Application Support/M3"),
            )
            .unwrap();
            let after_symlink = macos_nsh_discovery_dirs_for_home(Some(&home));
            assert_eq!(after_symlink.len(), 3);
            assert!(
                !after_symlink
                    .iter()
                    .any(|p| p.ends_with("Keychains") || p.ends_with("M3"))
            );
        }

        // Linux XDG paths include only existing dirs.
        let rt = home.join("xdg-rt");
        let data = home.join("xdg-data");
        std::fs::create_dir_all(rt.join("nsh-agent")).unwrap();
        std::fs::create_dir_all(data.join("m3")).unwrap();
        std::fs::create_dir_all(data.join("cadio")).unwrap();
        let linux_dirs = linux_nsh_discovery_dirs_for_env(Some(&home), Some(&rt), Some(&data));
        assert_eq!(
            linux_dirs,
            vec![rt.join("nsh-agent"), data.join("m3"), data.join("cadio")]
        );
    }
}
