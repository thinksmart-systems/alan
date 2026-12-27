//! Pure `aP` client for `/mnt/package` (`PackageFs`) and Host Store stdin secret submission.
//!
//! Zero `alan q` subprocesses are spawned for package list, inspect, stage, install,
//! enable, disable, upgrade, or uninstall. Only Host Store secret storage routes through
//! the Host credential stdin adapter (`alan q set-secret <credential_id>` via piped stdin).

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use alan_ap::{ErrorCode, FileKind};
use alan_shell::Shell;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};

use crate::client::{Session, fresh_uuid_v4};
use crate::worker::Update;

use super::staging::resolve_dir_package_id;
pub use super::staging::{parse_staged_preview_value, preview_mcp_json_local, snapshot_local_dir};
use super::types::{
    InstalledPackageView, MountAccess, PACKAGE_MOUNT_PATH, PackageBindingDoc,
    PackageCommandResultDto, PackageEventDoc, PackageManifestDoc, PackageProvenanceDoc,
    PackageStatusDoc, QuartermasterIntent, QuartermasterOp, QuartermasterUpdate, StagePreviewItem,
};

/// Explicit host directory grant scoped to one confined `fileserver` (`binding.json` / `SetBinding`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileserverGrantDirDto {
    pub path: String,
    #[serde(default)]
    pub access: MountAccess,
}

/// Existing non-UI binding grants preserved across Quartermaster `set_binding` edits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreservedBindingGrants {
    pub host_grant_ids: Vec<String>,
    pub allowed_mounts: Vec<String>,
    pub grant_dirs: Vec<FileserverGrantDirDto>,
    pub allow_local_unix_sockets: bool,
}

const READ_TIMEOUT: Duration = Duration::from_secs(4);
/// Remote Tap/artifact control operations may perform HTTPS fetches up to
/// `RemoteFetchLimits.timeout_secs` (30s default), so allow comfortable headroom.
pub(super) const REMOTE_CTL_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_MANUAL_BYTES: usize = 256 * 1024;

/// Floating package-fetching launchers that bypass content-addressed pinning at runtime.
pub const UNPINNED_RUNNERS: [&str; 5] = ["npx", "uvx", "bunx", "pip", "pnpx"];

/// Returns true if `command` invokes an unpinned external runner (`npx`, `uvx`, `bunx`, `pip`, `pnpx`).
pub fn is_unpinned_runner(command: &str) -> bool {
    let base = Path::new(command.trim())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    UNPINNED_RUNNERS.contains(&base)
}

/// Validates a canonical Quartermaster package identifier (`[a-z0-9]+(?:-[a-z0-9]+)*`).
pub fn canonical_package_id(raw: &str) -> Result<String> {
    let mut out = String::new();
    let mut last_dash = true;
    for c in raw.trim().to_ascii_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    ensure!(
        !trimmed.is_empty() && trimmed.len() <= 64,
        "invalid package identifier: `{raw}`"
    );
    Ok(trimmed)
}

/// Validates a Host Store credential identifier before piping a secret to stdin.
pub fn validate_credential_id(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    ensure!(
        !trimmed.is_empty()
            && trimmed.len() <= 128
            && !trimmed.contains("..")
            && !trimmed.contains('/')
            && !trimmed.contains('\\')
            && trimmed
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'),
        "invalid credential id `{raw}`"
    );
    Ok(trimmed.to_string())
}

/// Writes a Host Store secret strictly via piped stdin (`alan q set-secret <credential_id>`).
/// Never passes secret material in CLI arguments, logs, or `/mnt/package`.
pub fn set_host_secret_via_stdin(credential_id: &str, secret: &str) -> Result<()> {
    set_host_secret_with_runner(credential_id, secret, |args, stdin| {
        crate::cli_bridge::run_alan_sync_with_stdin(args, stdin)
    })
}

/// Injectable Host credential stdin runner so unit tests verify exact argv and stdin isolation.
pub fn set_host_secret_with_runner<F>(credential_id: &str, secret: &str, runner: F) -> Result<()>
where
    F: FnOnce(&[&str], &str) -> Result<String>,
{
    let id = validate_credential_id(credential_id)?;
    let trimmed = secret.trim();
    ensure!(!trimmed.is_empty(), "secret value must not be empty");
    let args = ["q", "set-secret", id.as_str()];
    let _ = runner(&args, trimmed)?;
    Ok(())
}

pub(super) async fn read_bounded(shell: &Shell, path: &str, max_bytes: usize) -> Result<Vec<u8>> {
    let bytes = shell
        .read_range_bounded(path, 0, None, max_bytes as u64, READ_TIMEOUT)
        .await
        .map_err(|code| anyhow::anyhow!("read {path}: {code:?}"))?;
    ensure!(
        bytes.len() <= max_bytes,
        "{path} exceeded {max_bytes}-byte client limit"
    );
    Ok(bytes)
}

/// Read an optional file over `aP`, distinguishing genuine [`ErrorCode::NotFound`] (`Ok(None)`)
/// from timeouts, I/O failures, permission errors, and size-limit violations (`Err(_)`).
pub(super) async fn read_optional_bounded(
    shell: &Shell,
    path: &str,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>> {
    match shell
        .read_range_bounded(path, 0, None, max_bytes as u64, READ_TIMEOUT)
        .await
    {
        Ok(bytes) => {
            ensure!(
                bytes.len() <= max_bytes,
                "{path} exceeded {max_bytes}-byte client limit"
            );
            Ok(Some(bytes))
        }
        Err(ErrorCode::NotFound) => Ok(None),
        Err(code) => bail!("read {path}: {code:?}"),
    }
}

/// Read and decode an optional JSON file over `aP`, preserving I/O and decode errors instead of
/// silently collapsing them to `None`.
pub(super) async fn read_optional_json<T: DeserializeOwned>(
    shell: &Shell,
    path: &str,
    max_bytes: usize,
) -> Result<Option<T>> {
    let Some(bytes) = read_optional_bounded(shell, path, max_bytes).await? else {
        return Ok(None);
    };
    let doc = serde_json::from_slice(&bytes).with_context(|| format!("decode {path}"))?;
    Ok(Some(doc))
}

/// Read all installed packages directly from `/mnt/package/installed/<pkg>/*` over `aP`.
pub async fn read_installed_packages(shell: &Shell) -> Result<Vec<InstalledPackageView>> {
    let installed_dir = format!("{PACKAGE_MOUNT_PATH}/installed");
    let mut names = tokio::time::timeout(READ_TIMEOUT, shell.ls(&installed_dir))
        .await
        .context("timed out listing /mnt/package/installed")?
        .map_err(|code| anyhow::anyhow!("list {installed_dir}: {code:?}"))?;
    names.retain(|n| !n.trim().is_empty());
    names.sort();

    let mut out = Vec::with_capacity(names.len());
    for raw_name in names {
        let pkg_id = raw_name.trim().trim_end_matches('/').to_string();
        if pkg_id.is_empty() || pkg_id.contains('/') || pkg_id.contains("..") {
            continue;
        }
        let base = format!("{installed_dir}/{pkg_id}");
        let manifest: PackageManifestDoc = match read_bounded(
            shell,
            &format!("{base}/manifest.json"),
            MAX_JSON_BYTES,
        )
        .await
        {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("decode {base}/manifest.json"))?,
            Err(err) => {
                tracing::warn!(package = %pkg_id, error = %err, "skipping unreadable package manifest");
                continue;
            }
        };
        let provenance: PackageProvenanceDoc = match read_optional_json(
            shell,
            &format!("{base}/provenance.json"),
            MAX_JSON_BYTES,
        )
        .await
        {
            Ok(Some(doc)) => doc,
            Ok(None) => PackageProvenanceDoc::default(),
            Err(err) => {
                tracing::warn!(package = %pkg_id, error = %err, "unreadable package provenance.json");
                PackageProvenanceDoc::default()
            }
        };
        let (binding, binding_error) = match read_optional_json::<PackageBindingDoc>(
            shell,
            &format!("{base}/binding.json"),
            MAX_JSON_BYTES,
        )
        .await
        {
            Ok(Some(doc)) => (doc, None),
            Ok(None) => (
                PackageBindingDoc {
                    package_id: pkg_id.clone(),
                    ..Default::default()
                },
                None,
            ),
            Err(err) => {
                tracing::warn!(
                    package = %pkg_id,
                    error = %err,
                    "unreadable package binding.json; marking binding status unknown"
                );
                (
                    PackageBindingDoc {
                        package_id: pkg_id.clone(),
                        ..Default::default()
                    },
                    Some(format!("{err:#}")),
                )
            }
        };
        let status: PackageStatusDoc =
            match read_optional_json(shell, &format!("{base}/status"), MAX_JSON_BYTES).await {
                Ok(Some(doc)) => doc,
                Ok(None) => PackageStatusDoc {
                    package_id: pkg_id.clone(),
                    ownership: manifest.ownership.clone(),
                    state: "installed".into(),
                    revision: manifest.revision.clone(),
                    binding_mode: binding.mode,
                    ..Default::default()
                },
                Err(err) => {
                    tracing::warn!(package = %pkg_id, error = %err, "unreadable package status");
                    PackageStatusDoc {
                        package_id: pkg_id.clone(),
                        ownership: manifest.ownership.clone(),
                        state: "installed".into(),
                        revision: manifest.revision.clone(),
                        binding_mode: binding.mode,
                        ..Default::default()
                    }
                }
            };

        let mut manual_paths: Vec<String> = manifest
            .capability_bill
            .manual_paths
            .iter()
            .map(|p| normalize_manual_rel(p))
            .filter(|p| !p.is_empty())
            .collect();
        if manual_paths.is_empty() {
            manual_paths = list_manuals_recursive(shell, &format!("{base}/man"), "", 0).await;
        }
        manual_paths.sort();
        manual_paths.dedup();

        let pending_upgrade = if status.upgrade_held {
            super::remote_client::read_pending_upgrade(shell, &pkg_id).await
        } else {
            None
        };

        out.push(InstalledPackageView {
            id: pkg_id,
            manifest,
            provenance,
            binding,
            binding_error,
            status,
            manual_paths,
            pending_upgrade,
        });
    }
    Ok(out)
}

fn normalize_manual_rel(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('/').trim_start_matches("./");
    if trimmed.is_empty() || trimmed.contains("..") || trimmed.contains('\0') {
        String::new()
    } else {
        trimmed.to_string()
    }
}

async fn list_manuals_recursive(
    shell: &Shell,
    dir: &str,
    prefix: &str,
    depth: usize,
) -> Vec<String> {
    if depth > 4 {
        return Vec::new();
    }
    let Ok(Ok(entries)) = tokio::time::timeout(READ_TIMEOUT, shell.ls(dir)).await else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.into_iter().take(64) {
        let name = entry.trim().trim_end_matches('/');
        if name.is_empty() || name.starts_with('.') {
            continue;
        }
        let full = format!("{dir}/{name}");
        let rel = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        };
        if shell
            .stat(&full)
            .await
            .is_ok_and(|s| s.qid.kind == FileKind::Dir)
        {
            let nested = Box::pin(list_manuals_recursive(shell, &full, &rel, depth + 1)).await;
            files.extend(nested);
        } else {
            files.push(rel);
        }
    }
    files
}

/// Read one manual file directly from `/mnt/package/installed/<pkg>/man/<rel>` over `aP`.
pub async fn read_manual(shell: &Shell, package_id: &str, manual_rel: &str) -> Result<String> {
    let rel = normalize_manual_rel(manual_rel);
    ensure!(!rel.is_empty(), "invalid manual path `{manual_rel}`");
    let path = format!("{PACKAGE_MOUNT_PATH}/installed/{package_id}/man/{rel}");
    let bytes = read_bounded(shell, &path, MAX_MANUAL_BYTES).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Commit a per-package control JSON command to `/mnt/package/installed/<pkg>/ctl`
/// and read any structured diagnostic from `/mnt/package/result[request_id]`.
pub async fn write_item_ctl(
    shell: &Shell,
    package_id: &str,
    request_id: &str,
    payload: &Value,
) -> Result<Option<PackageCommandResultDto>> {
    let wire = serde_json::to_vec(payload)?;
    let path = format!("{PACKAGE_MOUNT_PATH}/installed/{package_id}/ctl");
    let write_res = tokio::time::timeout(READ_TIMEOUT, shell.write(&path, &wire))
        .await
        .with_context(|| format!("timed out writing {path}"))?;
    let result_entry = read_result_entry(shell, request_id).await.ok().flatten();
    if let Err(code) = write_res {
        if let Some(res) = result_entry
            && !res.message.is_empty()
        {
            bail!("{}", res.message);
        }
        bail!("control write {path} failed ({code:?})");
    }
    if let Some(res) = &result_entry
        && !res.success
    {
        bail!(
            "{}",
            if res.message.is_empty() {
                "Package Service rejected control command"
            } else {
                res.message.as_str()
            }
        );
    }
    Ok(result_entry)
}

/// Commit a global control JSON command to `/mnt/package/ctl` and read `/mnt/package/result[request_id]`.
pub async fn write_global_ctl(
    shell: &Shell,
    request_id: &str,
    payload: &Value,
) -> Result<Option<PackageCommandResultDto>> {
    write_global_ctl_with_timeout(shell, request_id, payload, READ_TIMEOUT).await
}

/// Commit a global control JSON command to `/mnt/package/ctl` with an explicit timeout
/// (used by Phase 2 remote network-backed operations such as `tap_add`, `tap_sync`, `stage_remote`,
/// `install_remote`, `upgrade_remote`, and `sync_locked`).
pub async fn write_global_ctl_with_timeout(
    shell: &Shell,
    request_id: &str,
    payload: &Value,
    timeout: Duration,
) -> Result<Option<PackageCommandResultDto>> {
    let wire = serde_json::to_vec(payload)?;
    let ctl_path = format!("{PACKAGE_MOUNT_PATH}/ctl");
    let write_res = tokio::time::timeout(timeout, shell.write(&ctl_path, &wire))
        .await
        .context("timed out writing /mnt/package/ctl")?;
    let result_entry = read_result_entry(shell, request_id).await.ok().flatten();
    let is_structured_hold = result_entry.as_ref().is_some_and(|res| {
        matches!(res.action.as_str(), "tap_tofu_required" | "upgrade_held")
            && (res.tap_meta.is_some() || res.staged_review.is_some())
    });
    if is_structured_hold {
        return Ok(result_entry);
    }
    if let Err(code) = write_res {
        if let Some(res) = result_entry
            && !res.message.is_empty()
        {
            bail!("{}", res.message);
        }
        bail!("/mnt/package/ctl failed ({code:?})");
    }
    if let Some(res) = &result_entry
        && !res.success
    {
        bail!(
            "{}",
            if res.message.is_empty() {
                "Package Service rejected command"
            } else {
                res.message.as_str()
            }
        );
    }
    Ok(result_entry)
}

async fn read_result_entry(
    shell: &Shell,
    request_id: &str,
) -> Result<Option<PackageCommandResultDto>> {
    let bytes = read_bounded(
        shell,
        &format!("{PACKAGE_MOUNT_PATH}/result"),
        MAX_JSON_BYTES,
    )
    .await?;
    let map: BTreeMap<String, PackageCommandResultDto> =
        serde_json::from_slice(&bytes).context("decode /mnt/package/result")?;
    Ok(map.get(request_id).cloned())
}

/// Stream NDJSON lines from `/mnt/package/events` and notify the UI on every package event.
pub(crate) async fn events_tail(
    session: Session,
    key: String,
    dirty: std::sync::Arc<Notify>,
    updates: mpsc::UnboundedSender<Update>,
) {
    let path = format!("{PACKAGE_MOUNT_PATH}/events");
    let Ok(length) = session.shell.stat(&path).await.map(|s| s.length) else {
        return;
    };
    let Ok(mut tail) = session.shell.tail_from(&path, length).await else {
        return;
    };
    let mut pending = Vec::new();
    while let Ok(bytes) = tail.read(4096).await {
        if bytes.is_empty() {
            break;
        }
        pending.extend_from_slice(&bytes);
        while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
            let line = pending.drain(..=pos).collect::<Vec<_>>();
            if let Ok(event) = serde_json::from_slice::<PackageEventDoc>(&line) {
                dirty.notify_one();
                if updates
                    .send(Update::Quartermaster(QuartermasterUpdate::EventReceived {
                        key: key.clone(),
                        event,
                    }))
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}

/// Convert a withheld [`QuartermasterIntent`] into a matching failure update so UI flags unblock.
pub(crate) fn reject_intent(intent: QuartermasterIntent, message: String) -> QuartermasterUpdate {
    let QuartermasterIntent { key, op } = intent;
    match op {
        QuartermasterOp::FetchHostPackages => QuartermasterUpdate::HostPackagesFailed { key },
        QuartermasterOp::Refresh { request_seq } => QuartermasterUpdate::PackagesError {
            key,
            request_seq,
            message,
        },
        QuartermasterOp::ReadManual {
            request_seq,
            package_id,
            manual_path,
        } => QuartermasterUpdate::ManualLoaded {
            key,
            request_seq,
            package_id,
            manual_path,
            content: Err(message),
        },
        QuartermasterOp::StageDir { .. } | QuartermasterOp::StageMcpJson { .. } => {
            QuartermasterUpdate::StagePreview {
                key,
                items: Err(message),
            }
        }
        QuartermasterOp::Phase2(super::phase2_types::QuartermasterPhase2Op::VerifyLocked) => {
            QuartermasterUpdate::Phase2(
                super::phase2_types::QuartermasterPhase2Update::VerifyResult {
                    key,
                    ok: false,
                    message,
                },
            )
        }
        _ => QuartermasterUpdate::OpResult {
            key,
            ok: false,
            message,
            installed_ids: Vec::new(),
            refresh: false,
        },
    }
}

/// Handle one [`QuartermasterIntent`] inside the attached `aP` worker loop.
pub(crate) async fn handle_intent(
    session: &Session,
    intent: QuartermasterIntent,
    dirty: &Notify,
    updates: &mpsc::UnboundedSender<Update>,
) {
    let QuartermasterIntent { key, op } = intent;
    if key != session.boot_id {
        if matches!(op, QuartermasterOp::FetchHostPackages) {
            let _ = updates.send(Update::Quartermaster(
                QuartermasterUpdate::HostPackagesFailed { key },
            ));
        } else {
            let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::OpResult {
                key,
                ok: false,
                message: "Attached Alan Host changed before Quartermaster operation.".into(),
                installed_ids: Vec::new(),
                refresh: false,
            }));
        }
        return;
    }

    match op {
        QuartermasterOp::FetchHostPackages => match read_installed_packages(&session.shell).await {
            Ok(packages) => {
                let _ = updates.send(Update::Quartermaster(
                    QuartermasterUpdate::HostPackagesLoaded { key, packages },
                ));
            }
            Err(err) => {
                tracing::debug!(
                    boot = %key,
                    error = %err,
                    "background Host package-cache fetch failed"
                );
                let _ = updates.send(Update::Quartermaster(
                    QuartermasterUpdate::HostPackagesFailed { key },
                ));
            }
        },
        QuartermasterOp::Refresh { request_seq } => {
            match read_installed_packages(&session.shell).await {
                Ok(packages) => {
                    let _ =
                        updates.send(Update::Quartermaster(QuartermasterUpdate::PackagesLoaded {
                            key: key.clone(),
                            request_seq,
                            packages,
                        }));
                }
                Err(err) => {
                    let _ =
                        updates.send(Update::Quartermaster(QuartermasterUpdate::PackagesError {
                            key: key.clone(),
                            request_seq,
                            message: format!("{err:#}"),
                        }));
                }
            }
            super::remote_client::emit_remote_state(&session.shell, key, updates).await;
        }
        QuartermasterOp::ReadManual {
            request_seq,
            package_id,
            manual_path,
        } => {
            let content = read_manual(&session.shell, &package_id, &manual_path)
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::ManualLoaded {
                key,
                request_seq,
                package_id,
                manual_path,
                content,
            }));
        }
        QuartermasterOp::SetBinding {
            package_id,
            mode,
            access,
            allow_network,
            grants,
        } => {
            let req_id = fresh_uuid_v4();
            let mut cmd = json!({
                "op": "set_binding",
                "request_id": req_id,
                "mode": mode.as_wire(),
                "access": access.as_wire(),
                "allow_network": allow_network,
                "host_grant_ids": grants.host_grant_ids,
                "allowed_mounts": grants.allowed_mounts,
            });
            if !grants.grant_dirs.is_empty() {
                cmd["grant_dirs"] = json!(grants.grant_dirs);
            }
            if grants.allow_local_unix_sockets {
                cmd["allow_local_unix_sockets"] = Value::Bool(true);
            }
            match write_item_ctl(&session.shell, &package_id, &req_id, &cmd).await {
                Ok(_) => {
                    dirty.notify_one();
                    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::OpResult {
                        key,
                        ok: true,
                        message: format!(
                            "Saved `{package_id}` configuration ({}) — restart Host to apply runtime changes.",
                            mode.label()
                        ),
                        installed_ids: Vec::new(),
                        refresh: true,
                    }));
                }
                Err(err) => {
                    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::OpResult {
                        key,
                        ok: false,
                        message: format!("{err:#}"),
                        installed_ids: Vec::new(),
                        refresh: false,
                    }));
                }
            }
        }
        QuartermasterOp::StageDir { dir, package_id } => {
            let staged = async {
                let id = resolve_dir_package_id(&dir, package_id.as_deref())?;
                let snapshot = snapshot_local_dir(&dir)?;
                let req_id = fresh_uuid_v4();
                let cmd = json!({
                    "op": "stage",
                    "request_id": req_id,
                    "package_id": id,
                    "snapshot": snapshot,
                });
                let res = write_global_ctl(&session.shell, &req_id, &cmd).await?;
                let mut items = Vec::new();
                if let Some(r) = res {
                    if !r.staged_manifests.is_empty() {
                        items.extend(
                            r.staged_manifests
                                .iter()
                                .map(StagePreviewItem::from_manifest),
                        );
                    } else {
                        if let Some(pkg) = r.package.as_ref().and_then(parse_staged_preview_value) {
                            items.push(pkg);
                        }
                        for p in &r.packages {
                            if let Some(item) = parse_staged_preview_value(p) {
                                items.push(item);
                            }
                        }
                    }
                }
                Ok::<_, anyhow::Error>(items)
            }
            .await
            .map_err(|e| format!("{e:#}"));
            let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::StagePreview {
                key,
                items: staged,
            }));
        }
        QuartermasterOp::InstallDir { dir, package_id } => {
            let installed = async {
                let id = resolve_dir_package_id(&dir, package_id.as_deref())?;
                let snapshot = snapshot_local_dir(&dir)?;
                let req_id = fresh_uuid_v4();
                let cmd = json!({
                    "op": "install",
                    "request_id": req_id,
                    "package_id": id,
                    "snapshot": snapshot,
                });
                let _ = write_global_ctl(&session.shell, &req_id, &cmd).await?;
                Ok::<_, anyhow::Error>(id)
            }
            .await;
            match installed {
                Ok(id) => {
                    dirty.notify_one();
                    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::OpResult {
                        key,
                        ok: true,
                        message: format!(
                            "Installed `{id}` into Catalog (zero authority until enabled)"
                        ),
                        installed_ids: vec![id],
                        refresh: true,
                    }));
                }
                Err(err) => {
                    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::OpResult {
                        key,
                        ok: false,
                        message: format!("{err:#}"),
                        installed_ids: Vec::new(),
                        refresh: false,
                    }));
                }
            }
        }
        QuartermasterOp::StageMcpJson {
            raw_json,
            allow_network,
        } => {
            let staged = async {
                let req_id = fresh_uuid_v4();
                let cmd = json!({
                    "op": "stage_mcp_json",
                    "request_id": req_id,
                    "raw_json": raw_json,
                    "allow_network": allow_network,
                    "package_id": Value::Null,
                });
                let res = write_global_ctl(&session.shell, &req_id, &cmd).await?;
                let mut items = Vec::new();
                if let Some(r) = res {
                    if !r.staged_manifests.is_empty() {
                        items.extend(
                            r.staged_manifests
                                .iter()
                                .map(StagePreviewItem::from_manifest),
                        );
                    } else {
                        if let Some(pkg) = r.package.as_ref().and_then(parse_staged_preview_value) {
                            items.push(pkg);
                        }
                        for p in &r.packages {
                            if let Some(item) = parse_staged_preview_value(p) {
                                items.push(item);
                            }
                        }
                    }
                }
                if items.is_empty() {
                    items = preview_mcp_json_local(&raw_json)?;
                }
                Ok::<_, anyhow::Error>(items)
            }
            .await
            .map_err(|e| format!("{e:#}"));
            let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::StagePreview {
                key,
                items: staged,
            }));
        }
        QuartermasterOp::ImportMcpJson {
            raw_json,
            allow_network,
        } => {
            let imported = async {
                let req_id = fresh_uuid_v4();
                let cmd = json!({
                    "op": "import_mcp_json",
                    "request_id": req_id,
                    "raw_json": raw_json,
                    "allow_network": allow_network,
                    "package_id": Value::Null,
                });
                let res = write_global_ctl(&session.shell, &req_id, &cmd).await?;
                let mut ids = Vec::new();
                if let Some(r) = res {
                    for p in &r.packages {
                        if let Some(id) = p.get("id").and_then(Value::as_str) {
                            ids.push(id.to_string());
                        }
                    }
                    if ids.is_empty()
                        && let Some(id) = r
                            .package
                            .as_ref()
                            .and_then(|p| p.get("id"))
                            .and_then(Value::as_str)
                    {
                        ids.push(id.to_string());
                    }
                }
                Ok::<_, anyhow::Error>(ids)
            }
            .await;
            match imported {
                Ok(ids) => {
                    dirty.notify_one();
                    let label = if ids.is_empty() {
                        "Imported MCP package(s) into Catalog".into()
                    } else {
                        format!(
                            "Imported {} into Catalog (mcp2fs; enable in Inspector)",
                            ids.join(", ")
                        )
                    };
                    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::OpResult {
                        key,
                        ok: true,
                        message: label,
                        installed_ids: ids,
                        refresh: true,
                    }));
                }
                Err(err) => {
                    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::OpResult {
                        key,
                        ok: false,
                        message: format!("{err:#}"),
                        installed_ids: Vec::new(),
                        refresh: false,
                    }));
                }
            }
        }
        QuartermasterOp::Uninstall { package_id } => {
            let req_id = fresh_uuid_v4();
            let cmd = json!({
                "op": "uninstall",
                "request_id": req_id,
            });
            match write_item_ctl(&session.shell, &package_id, &req_id, &cmd).await {
                Ok(_) => {
                    dirty.notify_one();
                    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::OpResult {
                        key,
                        ok: true,
                        message: format!("Uninstalled `{package_id}`"),
                        installed_ids: Vec::new(),
                        refresh: true,
                    }));
                }
                Err(err) => {
                    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::OpResult {
                        key,
                        ok: false,
                        message: format!("{err:#}"),
                        installed_ids: Vec::new(),
                        refresh: false,
                    }));
                }
            }
        }
        QuartermasterOp::Phase2(phase2_op) => {
            super::remote_client::handle_phase2_op(session, key, phase2_op, dirty, updates).await;
        }
    }
}

#[cfg(test)]
mod bounded_read_tests {
    use super::*;
    use alan_ap::{Fid, FileKind, FileServer, InProcessTransport, reference::MemFs};
    use std::sync::Arc;

    #[tokio::test]
    async fn read_bounded_uses_read_range_bounded_and_enforces_size_limit() {
        let fs = Arc::new(MemFs::writable());
        fs.create(Fid::ROOT, Fid::new(10), "mnt", FileKind::Dir)
            .await
            .expect("create mnt");
        fs.create(Fid::new(10), Fid::new(11), "package", FileKind::Dir)
            .await
            .expect("create package");
        fs.create(Fid::new(11), Fid::new(12), "small.txt", FileKind::File)
            .await
            .expect("create small");
        fs.create(Fid::new(11), Fid::new(13), "large.txt", FileKind::File)
            .await
            .expect("create large");
        for fid in [10, 11, 12, 13] {
            fs.clunk(Fid::new(fid)).await.expect("clunk");
        }
        let shell = Shell::new(InProcessTransport::new(fs));
        shell
            .write("/mnt/package/small.txt", b"ok-payload")
            .await
            .expect("write small");
        shell
            .write("/mnt/package/large.txt", &vec![b'x'; 256])
            .await
            .expect("write large");

        let ok_bytes = read_bounded(&shell, "/mnt/package/small.txt", 64)
            .await
            .expect("small read should succeed");
        assert_eq!(ok_bytes, b"ok-payload");

        let err = read_bounded(&shell, "/mnt/package/large.txt", 64)
            .await
            .expect_err("oversized file must fail closed via read_range_bounded");
        assert!(err.to_string().contains("BadRequest"));
    }

    #[tokio::test]
    async fn fetch_host_packages_emits_host_packages_failed_on_error_and_reject() {
        let rejected = reject_intent(
            QuartermasterIntent {
                key: "boot-reject".into(),
                op: QuartermasterOp::FetchHostPackages,
            },
            "disconnected".into(),
        );
        assert!(matches!(
            rejected,
            QuartermasterUpdate::HostPackagesFailed { key } if key == "boot-reject"
        ));

        let shell = Shell::new(InProcessTransport::new(Arc::new(MemFs::writable())));
        let session = Session {
            shell,
            boot_id: "boot-err".into(),
            runtime_dir: std::path::PathBuf::new(),
        };
        let dirty = Notify::new();
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_intent(
            &session,
            QuartermasterIntent {
                key: "boot-err".into(),
                op: QuartermasterOp::FetchHostPackages,
            },
            &dirty,
            &tx,
        )
        .await;
        assert!(matches!(
            rx.try_recv().expect("HostPackagesFailed update"),
            Update::Quartermaster(QuartermasterUpdate::HostPackagesFailed { key })
                if key == "boot-err"
        ));
    }
}
