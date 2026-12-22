//! Discovery of the canonical Alan instance and explicit `--isolated` instances.
//!
//! The user's canonical `alan9` instance lives directly under the per-user
//! runtime directory (`~/Library/Application Support/Alan/run/` on macOS,
//! `$XDG_RUNTIME_DIR/alan/run` on Linux). Explicit `--isolated` or
//! `ALAN_INSTANCE_RUNTIME_DIR` instances live under `<runtime-dir>/Alan OS/`.
//! Discovery lists non-canonical candidates that pass owner/permission/readiness
//! checks without attaching to them until the user selects one.

use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Directory inside an isolated runtime dir that holds the Host endpoint files.
pub const HOST_DIR: &str = "Alan OS";
pub const SOCKET_FILE: &str = "namespace.ap.sock";
const STATUS_FILE: &str = "host.json";
const LOCK_FILE: &str = "host.lock";

/// Mirror of the Host's published `host.json` (`alan-os-host::HostStatus`).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct HostStatus {
    pub version: u16,
    #[serde(default = "legacy_protocol")]
    pub local_attachment_protocol_version: u16,
    pub boot_id: String,
    pub pid: u32,
    #[serde(default = "default_owner_kind")]
    pub owner_kind: String,
    pub readiness: String,
    pub socket: PathBuf,
}

fn legacy_protocol() -> u16 {
    1
}

fn default_owner_kind() -> String {
    "cli".to_string()
}

/// Processless client attachments (`attach_client`) arrived in protocol 4.
pub const MIN_CLIENT_PROTOCOL: u16 = 4;

/// One running instance that may be attached (canonical automatically, isolated on selection).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub runtime_dir: PathBuf,
    pub status: HostStatus,
}

impl Candidate {
    /// Short, stable label derived from the boot identity.
    pub fn short_id(&self) -> String {
        self.status.boot_id.chars().take(8).collect()
    }

    /// Unix socket path matching the canonical direct layout or isolated `Alan OS/` layout.
    pub fn socket_path(&self) -> PathBuf {
        socket_path(&self.runtime_dir)
    }

    /// True when this candidate resides at the user's canonical runtime directory.
    pub fn is_canonical(&self) -> bool {
        canonical_runtime_dir().is_some_and(|dir| crate::state::same_dir(&dir, &self.runtime_dir))
    }
}

/// Actual platform canonical per-user runtime directory (ignoring `ALAN_INSTANCE_RUNTIME_DIR`).
fn platform_canonical_runtime_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| home.join("Library/Application Support/Alan/run"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
        {
            return Some(xdg.join("alan/run"));
        }
        let tmp = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        Some(tmp.join(format!("alan-os-{}/run", current_uid())))
    }
}

/// Canonical per-user runtime directory matching `alan-os-host::HostEndpointPaths::canonical`,
/// honoring `ALAN_INSTANCE_RUNTIME_DIR` when explicitly overridden.
pub fn canonical_runtime_dir() -> Option<PathBuf> {
    if let Some(override_dir) = std::env::var_os("ALAN_INSTANCE_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
    {
        return Some(override_dir);
    }
    platform_canonical_runtime_dir()
}

/// Resolve the endpoint directory holding `host.json`, `namespace.ap.sock`, and `host.lock`.
///
/// Mirrors `HostEndpointPaths::resolve`: direct layout when the directory itself holds
/// endpoint files or matches the platform canonical runtime directory; `<dir>/Alan OS/` otherwise.
pub fn endpoint_dir(runtime_dir: &Path) -> PathBuf {
    let direct = runtime_dir.join(STATUS_FILE).exists()
        || runtime_dir.join(SOCKET_FILE).exists()
        || runtime_dir.join(LOCK_FILE).exists()
        || platform_canonical_runtime_dir().is_some_and(|dir| dir == runtime_dir);
    if direct {
        runtime_dir.to_path_buf()
    } else {
        runtime_dir.join(HOST_DIR)
    }
}

/// Resolve the `namespace.ap.sock` path for `runtime_dir`.
pub fn socket_path(runtime_dir: &Path) -> PathBuf {
    endpoint_dir(runtime_dir).join(SOCKET_FILE)
}

/// Probe the user's canonical runtime directory for a live, ready `alan9` instance.
pub fn inspect_canonical() -> Result<Candidate, Rejection> {
    let dir = canonical_runtime_dir().ok_or(Rejection::Missing)?;
    inspect_live(&dir)
}

/// Why a runtime directory was not offered for attachment.
#[derive(Debug, PartialEq, Eq)]
pub enum Rejection {
    Missing,
    NotOwned,
    Permissive,
    Malformed,
    NotReady,
    UnsupportedProtocol,
    ProcessGone,
}

/// Roots that may contain per-invocation runtime directories.
pub fn search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(tmp) = std::env::var_os("TMPDIR") {
        roots.push(PathBuf::from(tmp));
    }
    roots.push(PathBuf::from("/tmp"));
    roots.dedup();
    roots
}

/// List attachable instances under the given roots, newest boot first by pid.
pub fn discover(roots: &[PathBuf]) -> Vec<Candidate> {
    let mut found = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !name.starts_with("alan-") {
                continue;
            }
            if let Ok(candidate) = inspect_live(&entry.path())
                && !found
                    .iter()
                    .any(|c: &Candidate| c.status.boot_id == candidate.status.boot_id)
            {
                found.push(candidate);
            }
        }
    }
    found.sort_by_key(|c| std::cmp::Reverse(c.status.pid));
    found
}

/// Apply the same checks to discovered, explicitly supplied and reconnected targets.
pub fn inspect_live(runtime_dir: &Path) -> Result<Candidate, Rejection> {
    inspect(runtime_dir, current_uid(), process_alive)
}

/// Validate one runtime directory with an injectable liveness probe.
pub fn inspect(
    runtime_dir: &Path,
    uid: u32,
    alive: impl Fn(u32) -> bool,
) -> Result<Candidate, Rejection> {
    let ep = endpoint_dir(runtime_dir);
    let status_path = ep.join(STATUS_FILE);
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(status_path)
        .map_err(|_| Rejection::Missing)?;
    let meta = file.metadata().map_err(|_| Rejection::Missing)?;
    if !meta.is_file() {
        return Err(Rejection::Malformed);
    }
    if meta.uid() != uid {
        return Err(Rejection::NotOwned);
    }
    if meta.permissions().mode() & 0o7777 != 0o600 {
        return Err(Rejection::Permissive);
    }
    if has_active_lock(&ep) == Some(false) {
        return Err(Rejection::ProcessGone);
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|_| Rejection::Missing)?;
    let status = parse_status(&bytes)?;
    if status.pid == 0 || !alive(status.pid) {
        return Err(Rejection::ProcessGone);
    }
    Ok(Candidate {
        runtime_dir: runtime_dir.to_path_buf(),
        status,
    })
}

/// Non-creating `flock(LOCK_EX | LOCK_NB)` probe on `host.lock`.
/// Returns `None` if no lock file exists, `Some(true)` if another live host holds it,
/// and `Some(false)` if the lock file exists but is unheld (stale).
fn has_active_lock(ep: &Path) -> Option<bool> {
    let lock_path = ep.join(LOCK_FILE);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(lock_path)
        .ok()?;
    let fd = file.as_raw_fd();
    // SAFETY: `fd` is an open file descriptor owned by `file` for the duration of this call.
    let rc = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        // SAFETY: we just acquired the lock on `fd`; release it immediately before closing.
        let _ = unsafe { libc::flock(fd, libc::LOCK_UN) };
        Some(false)
    } else {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::WouldBlock {
            Some(true)
        } else {
            None
        }
    }
}

/// Parse and validate `host.json` contents.
pub fn parse_status(bytes: &[u8]) -> Result<HostStatus, Rejection> {
    let status: HostStatus = serde_json::from_slice(bytes).map_err(|_| Rejection::Malformed)?;
    if status.readiness != "ready" {
        return Err(Rejection::NotReady);
    }
    if status.local_attachment_protocol_version < MIN_CLIENT_PROTOCOL {
        return Err(Rejection::UnsupportedProtocol);
    }
    Ok(status)
}

pub fn current_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

fn process_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 performs only the existence/permission check.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// The documented terminal handoff for one Focus, as argv (never a shell string).
pub fn attach_argv(runtime_dir: &Path, agent_path: &str, boot_id: &str) -> Vec<String> {
    vec![
        "alan".into(),
        "attach".into(),
        "--runtime-dir".into(),
        runtime_dir.display().to_string(),
        "--agent".into(),
        agent_path.into(),
        "--boot-id".into(),
        boot_id.into(),
    ]
}

/// Copyable rendering of [`attach_argv`] with POSIX single-quote escaping.
pub fn attach_command(runtime_dir: &Path, agent_path: &str, boot_id: &str) -> String {
    attach_argv(runtime_dir, agent_path, boot_id)
        .iter()
        .map(|arg| shell_quote(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

fn shell_quote(arg: &str) -> String {
    let safe = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@".contains(c));
    if safe {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const READY: &str = r#"{"version":2,"local_attachment_protocol_version":4,
        "boot_id":"0b6c1d2e-0000-4000-8000-000000000001","pid":4242,
        "readiness":"ready","socket":"/tmp/alan-x/Alan OS/namespace.ap.sock"}"#;

    fn write_status(dir: &Path, body: &str, mode: u32) {
        let host = dir.join(HOST_DIR);
        std::fs::create_dir_all(&host).unwrap();
        let path = host.join(STATUS_FILE);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("alan-gui-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn ready_private_status_is_a_candidate() {
        let dir = temp_dir("ready");
        write_status(&dir, READY, 0o600);
        let candidate = inspect(&dir, current_uid(), |_| true).unwrap();
        assert_eq!(candidate.status.pid, 4242);
        assert_eq!(candidate.short_id(), "0b6c1d2e");
    }

    #[test]
    fn permissive_or_stale_status_is_rejected() {
        let dir = temp_dir("perm");
        write_status(&dir, READY, 0o644);
        assert_eq!(
            inspect(&dir, current_uid(), |_| true),
            Err(Rejection::Permissive)
        );
        write_status(&dir, READY, 0o600);
        assert_eq!(
            inspect(&dir, current_uid(), |_| false),
            Err(Rejection::ProcessGone)
        );
        assert_eq!(
            inspect(&dir, current_uid().wrapping_add(1), |_| true),
            Err(Rejection::NotOwned)
        );
    }

    #[test]
    fn explicit_status_requires_live_pid_private_mode_and_regular_file() {
        let dir = temp_dir("explicit");
        let ready = READY.replace("4242", &std::process::id().to_string());
        write_status(&dir, &ready, 0o600);
        assert!(inspect_live(&dir).is_ok());
        write_status(&dir, &READY.replace("4242", "0"), 0o600);
        assert_eq!(inspect_live(&dir), Err(Rejection::ProcessGone));
        write_status(&dir, &ready, 0o700);
        assert_eq!(inspect_live(&dir), Err(Rejection::Permissive));
        write_status(&dir, &ready, 0o600);
        let status = dir.join(HOST_DIR).join(STATUS_FILE);
        let other = dir.join("other");
        std::fs::rename(&status, &other).unwrap();
        std::os::unix::fs::symlink(other, &status).unwrap();
        assert!(inspect_live(&dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stopping_or_old_protocol_hosts_are_not_offered() {
        let stopping = READY.replace("\"ready\"", "\"stopping\"");
        assert_eq!(parse_status(stopping.as_bytes()), Err(Rejection::NotReady));
        let old = READY.replace("\"local_attachment_protocol_version\":4", "\"x\":0");
        assert!(parse_status(old.as_bytes()).is_err());
    }

    #[test]
    fn attach_command_quotes_runtime_paths_with_spaces() {
        let boot = "0b6c1d2e-0000-4000-8000-000000000001";
        let cmd = attach_command(Path::new("/tmp/alan-1 2"), "/agent/8", boot);
        assert_eq!(
            cmd,
            "alan attach --runtime-dir '/tmp/alan-1 2' --agent /agent/8 --boot-id 0b6c1d2e-0000-4000-8000-000000000001"
        );
        let argv = attach_argv(Path::new("/tmp/x'y"), "/agent/7", boot);
        assert_eq!(argv[3], "/tmp/x'y");
        assert!(attach_command(Path::new("/tmp/x'y"), "/agent/7", boot).contains(r"'/tmp/x'\''y'"));
    }

    #[test]
    fn canonical_direct_layout_and_owner_kind_are_accepted() {
        let dir = temp_dir("canonical-direct");
        let body = format!(
            r#"{{"version":2,"local_attachment_protocol_version":4,"boot_id":"11111111-0000-4000-8000-000000000001","pid":{},"owner_kind":"desktop_app","readiness":"ready","socket":"{}"}}"#,
            std::process::id(),
            dir.join(SOCKET_FILE).display()
        );
        let status_path = dir.join(STATUS_FILE);
        std::fs::write(&status_path, body).unwrap();
        std::fs::set_permissions(&status_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let candidate = inspect_live(&dir).expect("direct canonical layout");
        assert_eq!(candidate.status.owner_kind, "desktop_app");
        assert_eq!(candidate.socket_path(), dir.join(SOCKET_FILE));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stale_unheld_host_lock_is_rejected_and_held_lock_is_accepted() {
        let dir = temp_dir("lock-probe");
        let body = READY.replace("4242", &std::process::id().to_string());
        let status_path = dir.join(STATUS_FILE);
        std::fs::write(&status_path, &body).unwrap();
        std::fs::set_permissions(&status_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let lock_path = dir.join(LOCK_FILE);
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        // Unheld host.lock indicates a crashed/stale host.
        assert_eq!(inspect_live(&dir), Err(Rejection::ProcessGone));
        // Holding an exclusive flock proves the host is active.
        // SAFETY: lock_file owns the fd for the duration of this test block.
        let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_eq!(rc, 0);
        assert!(inspect_live(&dir).is_ok());
        drop(lock_file);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
