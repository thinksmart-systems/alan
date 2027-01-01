use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use alan_os_host::{
    HostEndpointPaths, HostReadiness, HostStatus, SavedGitPushRule, SavedProjectGrantRecord,
    SavedProjectGrantStore,
};
use alan_service_manager::HostMountAccess;
use anyhow::{Context, Result};
use clap::{Subcommand, ValueEnum};
use serde::Serialize;

/// Explicit runtime directory of a live Alan instance selected by its native caller.
pub const INSTANCE_RUNTIME_DIR_ENV: &str = "ALAN_INSTANCE_RUNTIME_DIR";

const HOST_DIR: &str = "Alan OS";
const STATUS_FILE: &str = "host.json";
const SUPPORTED_HOST_STATUS_VERSION: u16 = 2;

/// One live, attachable Alan instance discovered under `$TMPDIR` or `/tmp`.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct LiveInstance {
    pub boot_id: String,
    pub short_id: String,
    pub pid: u32,
    pub runtime_dir: PathBuf,
    pub socket: PathBuf,
    pub attach_cmd: String,
}

/// Discover live attachable Alan instances (canonical + isolated under `$TMPDIR` and `/tmp`) and print them.
pub fn list_live_instances(json: bool) -> Result<()> {
    let mut instances = discover_live_instances(&discovery_roots());
    if let Ok(canonical) = HostEndpointPaths::canonical()
        && let Some(instance) =
            inspect_direct_endpoint(&canonical.root, true, current_uid(), process_alive)
        && !instances
            .iter()
            .any(|existing| existing.boot_id == instance.boot_id)
    {
        instances.push(instance);
        instances.sort_by_key(|instance| std::cmp::Reverse(instance.pid));
    }
    println!("{}", format_live_instances(&instances, json)?);
    Ok(())
}

fn discovery_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(tmp) = std::env::var_os("TMPDIR").filter(|value| !value.is_empty()) {
        roots.push(PathBuf::from(tmp));
    }
    roots.push(PathBuf::from("/tmp"));
    roots.dedup();
    roots
}

/// Discover live attachable Alan instances under the given root directories, sorted by PID descending.
pub(crate) fn discover_live_instances(roots: &[PathBuf]) -> Vec<LiveInstance> {
    discover_live_instances_with(roots, current_uid(), process_alive)
}

fn discover_live_instances_with(
    roots: &[PathBuf],
    uid: u32,
    alive: impl Fn(u32) -> bool,
) -> Vec<LiveInstance> {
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
            if let Some(instance) = inspect_live_instance(&entry.path(), uid, &alive)
                && !found
                    .iter()
                    .any(|existing: &LiveInstance| existing.boot_id == instance.boot_id)
            {
                found.push(instance);
            }
        }
    }
    found.sort_by_key(|instance| std::cmp::Reverse(instance.pid));
    found
}

fn inspect_live_instance(
    runtime_dir: &Path,
    uid: u32,
    alive: impl Fn(u32) -> bool,
) -> Option<LiveInstance> {
    if !is_owned_private_dir(runtime_dir, uid) {
        return None;
    }
    let host_dir = runtime_dir.join(HOST_DIR);
    inspect_endpoint_dir(&host_dir, runtime_dir, false, uid, alive)
}

fn inspect_direct_endpoint(
    endpoint_dir: &Path,
    is_canonical: bool,
    uid: u32,
    alive: impl Fn(u32) -> bool,
) -> Option<LiveInstance> {
    inspect_endpoint_dir(endpoint_dir, endpoint_dir, is_canonical, uid, alive)
}

fn inspect_endpoint_dir(
    host_dir: &Path,
    runtime_dir: &Path,
    is_canonical: bool,
    uid: u32,
    alive: impl Fn(u32) -> bool,
) -> Option<LiveInstance> {
    if !is_owned_private_dir(host_dir, uid) {
        return None;
    }
    let status_path = host_dir.join(STATUS_FILE);
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(status_path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.uid() != uid || (meta.permissions().mode() & 0o7777) != 0o600 {
        return None;
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let status: HostStatus = serde_json::from_slice(&bytes).ok()?;
    if status.version != SUPPORTED_HOST_STATUS_VERSION
        || status.readiness != HostReadiness::Ready
        || !status.supports_processless_attachment()
        || status.pid == 0
        || !alive(status.pid)
    {
        return None;
    }
    let endpoint_paths = if is_canonical {
        HostEndpointPaths::from_endpoint_dir(host_dir).ok()?
    } else {
        HostEndpointPaths::from_runtime_dir(runtime_dir).ok()?
    };
    if !endpoint_paths.has_active_host_lock().ok()? {
        return None;
    }
    let boot_id = status.boot_id.to_string();
    let short_id: String = boot_id.chars().take(8).collect();
    let attach_cmd = if is_canonical {
        "alan attach".to_string()
    } else {
        format_attach_cmd(runtime_dir)
    };
    Some(LiveInstance {
        boot_id,
        short_id,
        pid: status.pid,
        runtime_dir: runtime_dir.to_path_buf(),
        socket: status.socket,
        attach_cmd,
    })
}

fn is_owned_private_dir(path: &Path, uid: u32) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    !meta.file_type().is_symlink()
        && meta.is_dir()
        && meta.uid() == uid
        && (meta.permissions().mode() & 0o7777) == 0o700
}

#[allow(unsafe_code, reason = "POSIX geteuid syscall for owner check")]
fn current_uid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

#[allow(unsafe_code, reason = "POSIX kill(pid, 0) liveness probe")]
fn process_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 performs only an existence/permission check.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn format_attach_cmd(runtime_dir: &Path) -> String {
    let dir = runtime_dir.display().to_string();
    format!(
        "{INSTANCE_RUNTIME_DIR_ENV}={} alan attach",
        shell_quote(&dir)
    )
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

pub(crate) fn format_live_instances(instances: &[LiveInstance], json: bool) -> Result<String> {
    if json {
        return Ok(serde_json::to_string_pretty(instances)?);
    }
    if instances.is_empty() {
        return Ok("No live Alan instances found.".to_string());
    }
    let mut lines = Vec::with_capacity(instances.len() * 2);
    for instance in instances {
        lines.push(format!(
            "{}  pid={}  dir={}  socket={}",
            instance.short_id,
            instance.pid,
            instance.runtime_dir.display(),
            instance.socket.display()
        ));
        lines.push(format!("  attach: {}", instance.attach_cmd));
    }
    Ok(lines.join("\n"))
}

pub fn explicit_instance_paths() -> Result<alan_os_host::HostEndpointPaths> {
    let runtime = std::env::var_os(INSTANCE_RUNTIME_DIR_ENV)
        .context("select a live Alan instance with ALAN_INSTANCE_RUNTIME_DIR")?;
    alan_os_host::HostEndpointPaths::resolve(Some(&PathBuf::from(runtime)))
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub enum HostGrantAccessArg {
    ReadOnly,
    ReadWrite,
}

impl From<HostGrantAccessArg> for HostMountAccess {
    fn from(value: HostGrantAccessArg) -> Self {
        match value {
            HostGrantAccessArg::ReadOnly => Self::ReadOnly,
            HostGrantAccessArg::ReadWrite => Self::ReadWrite,
        }
    }
}

/// Manage explicit System Store project delegation grants (`alan host grant ...`).
#[derive(Subcommand, Debug)]
pub enum HostGrantAction {
    /// Save an explicit standing project delegation grant in System Store
    Save {
        /// Stable grant identifier (`[a-zA-Z0-9_-]`)
        id: String,
        /// Existing Host directory path (symlinks rejected)
        host_path: PathBuf,
        /// Access level (`read-only` or `read-write`)
        #[arg(long, value_enum, default_value_t = HostGrantAccessArg::ReadWrite)]
        access: HostGrantAccessArg,
        /// Optional human-readable grant label
        #[arg(long)]
        label: Option<String>,
        /// Optional remote name for scoped non-destructive `git push` delegation
        #[arg(long = "git-push-remote")]
        git_push_remote: Option<String>,
        /// Optional branch name or trailing-`*` prefix allowed for ordinary `git push`
        #[arg(long = "git-push-branch")]
        git_push_branches: Vec<String>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// List saved System Store project delegation grants
    List {
        /// Include revoked grants in the listing
        #[arg(long)]
        all: bool,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Revoke a saved project delegation grant (and revoke on any selected live instance)
    Revoke {
        /// Grant identifier to revoke
        id: String,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
}

/// Execute `alan host grant ...` against the System Store (and live instance if selected).
pub async fn run_host_grant_action(action: HostGrantAction) -> Result<()> {
    let store = SavedProjectGrantStore::system()?;
    run_host_grant_action_with_store(&store, action, std::env::var_os(INSTANCE_RUNTIME_DIR_ENV))
        .await
}

pub(crate) async fn run_host_grant_action_with_store(
    store: &SavedProjectGrantStore,
    action: HostGrantAction,
    live_runtime_dir: Option<std::ffi::OsString>,
) -> Result<()> {
    match action {
        HostGrantAction::Save {
            id,
            host_path,
            access,
            label,
            git_push_remote,
            git_push_branches,
            json,
        } => {
            let mut git_push_rules = Vec::new();
            if !git_push_branches.is_empty() {
                git_push_rules.push(SavedGitPushRule {
                    remote: git_push_remote,
                    branches: git_push_branches,
                });
            } else if git_push_remote.is_some() {
                anyhow::bail!("`--git-push-remote` requires at least one `--git-push-branch`");
            }
            let record = store.save_grant(
                &id,
                &host_path,
                access.into(),
                label.as_deref(),
                git_push_rules,
            )?;
            print_grant_record(&record, "saved", json)?;
        }
        HostGrantAction::List { all, json } => {
            let grants = store.list_grants()?;
            println!("{}", format_grant_list(&grants, all, json)?);
        }
        HostGrantAction::Revoke { id, json } => {
            let record = store.revoke_grant(&id)?;
            let runtime = live_runtime_dir.as_deref().map(Path::new);
            let live = revoke_live_grant(runtime, &record).await;
            let status = live.as_ref().copied().unwrap_or("unconfirmed");
            if json {
                let mut receipt = serde_json::to_value(&record)?;
                receipt["saved"] = "revoked".into();
                receipt["live"] = status.into();
                if let Err(error) = &live {
                    receipt["live_error"] = format!("{error:#}").into();
                }
                println!("{}", serde_json::to_string_pretty(&receipt)?);
            } else {
                print_grant_record(&record, "revoked saved", false)?;
                println!("Live Host grant: {status}");
            }
            live.context("saved grant revoked, live revocation unconfirmed")?;
        }
    }
    Ok(())
}

async fn revoke_live_grant(
    runtime: Option<&Path>,
    record: &SavedProjectGrantRecord,
) -> Result<&'static str> {
    let paths = HostEndpointPaths::resolve(runtime)?;
    if !paths.has_active_host_lock()? {
        return Ok("offline");
    }
    let control = alan_os_host::HostCommandPlane::new(paths);
    let revoked = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        control.revoke_saved_host_mount(&record.id, record.revision),
    )
    .await
    .context("timed out waiting for Host acknowledgement")??;
    Ok(if revoked { "revoked" } else { "inactive" })
}

fn format_grant_list(grants: &[SavedProjectGrantRecord], all: bool, json: bool) -> Result<String> {
    let revoked_count = grants.iter().filter(|grant| grant.revoked).count();
    let visible: Vec<&SavedProjectGrantRecord> = if all {
        grants.iter().collect()
    } else {
        grants.iter().filter(|grant| !grant.revoked).collect()
    };
    if json {
        return Ok(serde_json::to_string_pretty(&visible)?);
    }
    if visible.is_empty() {
        if !all && revoked_count > 0 {
            return Ok(format!(
                "No active project grants ({revoked_count} revoked; pass --all to show)."
            ));
        }
        return Ok("No saved project grants.".to_string());
    }
    let mut lines = Vec::with_capacity(visible.len());
    for grant in visible {
        let status = if grant.revoked { "revoked" } else { "active" };
        lines.push(format!(
            "{} [{}] rev={} {} -> {} ({:?}, dev={}, ino={})",
            grant.id,
            status,
            grant.revision,
            grant.namespace_path,
            grant.canonical_path.display(),
            grant.access,
            grant.dev,
            grant.ino
        ));
    }
    Ok(lines.join("\n"))
}

fn print_grant_record(record: &SavedProjectGrantRecord, verb: &str, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(record)?);
    } else {
        println!(
            "{verb} grant `{}` -> {} (namespace={}, rev={}, dev={}, ino={})",
            record.id,
            record.canonical_path.display(),
            record.namespace_path,
            record.revision,
            record.dev,
            record.ino
        );
    }
    Ok(())
}

pub(crate) async fn print_host_mount_state(shell: &alan_shell::Shell, json: bool) -> Result<()> {
    let request_ids: Vec<String> = shell
        .ls("/mnt/host-mount/requests")
        .await?
        .into_iter()
        .filter(|entry| !matches!(entry.as_str(), "clone" | "events"))
        .collect();
    let mut requests = Vec::with_capacity(request_ids.len());
    for request_id in request_ids {
        let base = format!("/mnt/host-mount/requests/{request_id}");
        let status = String::from_utf8(shell.cat(&format!("{base}/status")).await?)?;
        let request = String::from_utf8(shell.cat(&format!("{base}/request")).await?)?;
        requests.push((request_id, status.trim().to_string(), request));
    }
    let grant_ids = shell.ls("/mnt/host-mount/grants").await?;
    let mut grants = Vec::with_capacity(grant_ids.len());
    for grant_id in grant_ids {
        let record = String::from_utf8(
            shell
                .cat(&format!("/mnt/host-mount/grants/{grant_id}/record"))
                .await?,
        )?;
        grants.push((grant_id, record));
    }
    if json {
        let parse_or_str = |s: &str| {
            serde_json::from_str::<serde_json::Value>(s)
                .unwrap_or_else(|_| serde_json::Value::String(s.to_string()))
        };
        let payload = serde_json::json!({
            "requests": requests.iter().map(|(id, st, req)| serde_json::json!({ "id": id, "status": st, "request": parse_or_str(req) })).collect::<Vec<_>>(),
            "grants": grants.iter().map(|(id, rec)| serde_json::json!({ "id": id, "record": parse_or_str(rec) })).collect::<Vec<_>>(),
        });
        println!("{}", super::encode_cli_json(&payload)?);
        return Ok(());
    }
    println!("requests:");
    if requests.is_empty() {
        println!("  (none)");
    }
    for (request_id, status, request) in &requests {
        println!("  {request_id} [{status}] {request}");
    }
    println!("grants:");
    if grants.is_empty() {
        println!("  (none)");
    }
    for (grant_id, record) in &grants {
        println!("  {grant_id} {record}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn host_grant_cli_round_trip_save_list_and_revoke() {
        let store_dir = tempfile::tempdir().unwrap();
        let store = SavedProjectGrantStore::from_path(store_dir.path().join("grants.json"));
        let project = tempfile::tempdir().unwrap();

        run_host_grant_action_with_store(
            &store,
            HostGrantAction::Save {
                id: "my-repo".into(),
                host_path: project.path().to_path_buf(),
                access: HostGrantAccessArg::ReadWrite,
                label: Some("My Repo".into()),
                git_push_remote: Some("origin".into()),
                git_push_branches: vec!["feat/*".into()],
                json: false,
            },
            None,
        )
        .await
        .unwrap();

        let listed = store.list_grants().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "my-repo");
        assert!(!listed[0].revoked);
        assert_eq!(listed[0].git_push_rules.len(), 1);

        run_host_grant_action_with_store(
            &store,
            HostGrantAction::List {
                all: false,
                json: true,
            },
            None,
        )
        .await
        .unwrap();

        run_host_grant_action_with_store(
            &store,
            HostGrantAction::Revoke {
                id: "my-repo".into(),
                json: false,
            },
            Some(store_dir.path().as_os_str().to_owned()),
        )
        .await
        .unwrap();

        assert!(store.get_grant("my-repo").unwrap().revoked);
        assert!(store.revalidate_grant("my-repo").is_err());

        // Default list hides revoked grants and reports the revoked count.
        let after_revoke = store.list_grants().unwrap();
        let active_text = format_grant_list(&after_revoke, false, false).unwrap();
        assert_eq!(
            active_text,
            "No active project grants (1 revoked; pass --all to show)."
        );
        let active_json: serde_json::Value =
            serde_json::from_str(&format_grant_list(&after_revoke, false, true).unwrap()).unwrap();
        assert_eq!(active_json, serde_json::json!([]));

        // `--all` includes revoked grants in both text and JSON output.
        let all_text = format_grant_list(&after_revoke, true, false).unwrap();
        assert!(all_text.contains("my-repo [revoked]"), "{all_text}");
        let all_json: serde_json::Value =
            serde_json::from_str(&format_grant_list(&after_revoke, true, true).unwrap()).unwrap();
        assert_eq!(all_json.as_array().unwrap().len(), 1);
        assert_eq!(all_json[0]["id"], "my-repo");
        assert_eq!(all_json[0]["revoked"], true);
    }

    #[tokio::test]
    async fn host_grant_list_filters_revoked_when_active_grants_exist() {
        let store_dir = tempfile::tempdir().unwrap();
        let store = SavedProjectGrantStore::from_path(store_dir.path().join("grants.json"));
        let active_dir = tempfile::tempdir().unwrap();
        let revoked_dir = tempfile::tempdir().unwrap();

        store
            .save_grant(
                "active-repo",
                active_dir.path(),
                HostMountAccess::ReadWrite,
                None,
                vec![],
            )
            .unwrap();
        store
            .save_grant(
                "old-repo",
                revoked_dir.path(),
                HostMountAccess::ReadOnly,
                None,
                vec![],
            )
            .unwrap();
        store.revoke_grant("old-repo").unwrap();

        let grants = store.list_grants().unwrap();
        let default_text = format_grant_list(&grants, false, false).unwrap();
        assert!(default_text.contains("active-repo [active]"));
        assert!(!default_text.contains("old-repo"));

        let default_json: Vec<serde_json::Value> =
            serde_json::from_str(&format_grant_list(&grants, false, true).unwrap()).unwrap();
        assert_eq!(default_json.len(), 1);
        assert_eq!(default_json[0]["id"], "active-repo");

        let all_text = format_grant_list(&grants, true, false).unwrap();
        assert!(all_text.contains("active-repo [active]"));
        assert!(all_text.contains("old-repo [revoked]"));
    }

    fn write_mock_instance(
        root: &Path,
        dir_name: &str,
        modes: (u32, u32),
        boot_id: &str,
        pid: u32,
        readiness: &str,
        protocol: u16,
    ) -> PathBuf {
        let (dir_mode, file_mode) = modes;
        let runtime_dir = root.join(dir_name);
        let host_dir = runtime_dir.join(HOST_DIR);
        std::fs::create_dir_all(&host_dir).unwrap();
        let socket = host_dir.join("namespace.ap.sock");
        let body = serde_json::json!({
            "version": 2,
            "local_attachment_protocol_version": protocol,
            "boot_id": boot_id,
            "pid": pid,
            "readiness": readiness,
            "socket": socket,
        });
        let status_path = host_dir.join(STATUS_FILE);
        std::fs::write(&status_path, serde_json::to_vec(&body).unwrap()).unwrap();
        std::fs::set_permissions(&status_path, std::fs::Permissions::from_mode(file_mode)).unwrap();
        std::fs::set_permissions(&host_dir, std::fs::Permissions::from_mode(dir_mode)).unwrap();
        std::fs::set_permissions(&runtime_dir, std::fs::Permissions::from_mode(dir_mode)).unwrap();
        runtime_dir
    }

    #[allow(
        unsafe_code,
        reason = "POSIX flock syscall for Host singleton lock test fixture"
    )]
    fn acquire_mock_host_lock(runtime_dir: &Path) -> std::fs::File {
        use std::os::fd::AsRawFd;
        let paths = HostEndpointPaths::from_runtime_dir(runtime_dir).unwrap();
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .open(&paths.lock)
            .unwrap();
        std::fs::set_permissions(&paths.lock, std::fs::Permissions::from_mode(0o600)).unwrap();
        // SAFETY: file owns a valid descriptor for the lifetime of the test fixture.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_eq!(rc, 0, "failed to acquire mock Host lock");
        file
    }

    #[test]
    fn discover_live_instances_filters_dead_permissive_stopping_and_legacy() {
        // Use `/tmp` so mock runtime paths stay well under macOS's 104-byte Unix socket limit.
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let live_pid = std::process::id();
        let live_boot = "0b6c1d2e-0000-4000-8000-000000000001";
        let live_dir = write_mock_instance(
            root.path(),
            "alan-live",
            (0o700, 0o600),
            live_boot,
            live_pid,
            "ready",
            4,
        );
        let _live_lock = acquire_mock_host_lock(&live_dir);
        // Stale ready status whose PID belongs to a live unrelated process (no active Host lock).
        let stale_dir = write_mock_instance(
            root.path(),
            "alan-stale",
            (0o700, 0o600),
            "77777777-0000-4000-8000-000000000008",
            live_pid,
            "ready",
            4,
        );
        // Create an unlocked lock file to simulate a crashed Host whose lock was released by the OS.
        let stale_lock_path = HostEndpointPaths::from_runtime_dir(&stale_dir)
            .unwrap()
            .lock;
        std::fs::write(&stale_lock_path, b"").unwrap();
        std::fs::set_permissions(&stale_lock_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        // Dead PID (99999999 is not alive in the injectable probe, or u32::MAX / 0).
        let dead_dir = write_mock_instance(
            root.path(),
            "alan-dead",
            (0o700, 0o600),
            "11111111-0000-4000-8000-000000000002",
            0,
            "ready",
            4,
        );
        let _dead_lock = acquire_mock_host_lock(&dead_dir);
        // Permissive runtime directory mode (0755 instead of 0700).
        write_mock_instance(
            root.path(),
            "alan-permissive-dir",
            (0o755, 0o600),
            "22222222-0000-4000-8000-000000000003",
            live_pid,
            "ready",
            4,
        );
        // Permissive host.json mode (0644 instead of 0600).
        let perm_file_dir = write_mock_instance(
            root.path(),
            "alan-permissive-file",
            (0o700, 0o644),
            "33333333-0000-4000-8000-000000000004",
            live_pid,
            "ready",
            4,
        );
        let _perm_file_lock = acquire_mock_host_lock(&perm_file_dir);
        // Stopping readiness.
        let stopping_dir = write_mock_instance(
            root.path(),
            "alan-stopping",
            (0o700, 0o600),
            "44444444-0000-4000-8000-000000000005",
            live_pid,
            "stopping",
            4,
        );
        let _stopping_lock = acquire_mock_host_lock(&stopping_dir);
        // Legacy attachment protocol version (1).
        let legacy_dir = write_mock_instance(
            root.path(),
            "alan-legacy",
            (0o700, 0o600),
            "55555555-0000-4000-8000-000000000006",
            live_pid,
            "ready",
            1,
        );
        let _legacy_lock = acquire_mock_host_lock(&legacy_dir);
        // Unrelated directory name (does not start with `alan-`).
        let other_dir = write_mock_instance(
            root.path(),
            "other-live",
            (0o700, 0o600),
            "66666666-0000-4000-8000-000000000007",
            live_pid,
            "ready",
            4,
        );
        let _other_lock = acquire_mock_host_lock(&other_dir);

        let found = discover_live_instances(&[root.path().to_path_buf()]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].boot_id, live_boot);
        assert_eq!(found[0].short_id, "0b6c1d2e");
        assert_eq!(found[0].pid, live_pid);
        assert_eq!(found[0].runtime_dir, live_dir);
        assert_eq!(
            found[0].attach_cmd,
            format!(
                "ALAN_INSTANCE_RUNTIME_DIR={} alan attach",
                live_dir.display()
            )
        );

        let text = format_live_instances(&found, false).unwrap();
        assert!(text.contains("0b6c1d2e"), "{text}");
        assert!(text.contains(&format!("pid={live_pid}")), "{text}");
        assert!(text.contains(&found[0].attach_cmd), "{text}");

        let json: serde_json::Value =
            serde_json::from_str(&format_live_instances(&found, true).unwrap()).unwrap();
        assert_eq!(json.as_array().unwrap().len(), 1);
        assert_eq!(json[0]["boot_id"], live_boot);
        assert_eq!(json[0]["short_id"], "0b6c1d2e");
        assert_eq!(json[0]["pid"], live_pid);
        assert_eq!(json[0]["attach_cmd"], found[0].attach_cmd);

        assert_eq!(
            format_live_instances(&[], false).unwrap(),
            "No live Alan instances found."
        );
        assert_eq!(format_live_instances(&[], true).unwrap(), "[]");
    }
}
