//! Explicit 3-way conflict-checked sync-back (`base` vs `workspace` vs `host_now`).

use super::{WorkspaceRecord, hash::sha256_file, journal};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::Serialize;

use super::gc::now_ms;
use super::manifest::{ManifestEntry, TreeManifest, same_optional_entry};
use super::types::{
    ConflictReason, CowWorkspaceError, IntentProvenance, SyncBackReport, SyncConflict,
    WorkspaceBacking, WorkspaceRef,
};
use crate::paths::SystemStorePaths;

#[derive(Serialize)]
struct SyncAuditRecord<'a> {
    audit_record_id: &'a str,
    workspace_ref: &'a WorkspaceRef,
    backing_kind: WorkspaceBacking,
    timestamp_ms: u128,
    workstream: &'a str,
    rollout_ref: &'a str,
    why: &'a str,
    applied_paths: &'a [String],
    deleted_paths: &'a [String],
}

pub(super) fn observe(root: &Path, rel: &str) -> Result<Option<ManifestEntry>> {
    validate_host_target_safe(root, rel)?;
    let path = root.join(rel);
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if meta.is_symlink() {
        return Ok(Some(ManifestEntry::Symlink {
            target: fs::read_link(path)?,
        }));
    }
    ensure!(meta.is_file(), "not a regular sync target");
    let (digest, size) = sha256_file(&path)?;
    let mode = meta.permissions().mode() & 0o7777;
    Ok(Some(ManifestEntry::File {
        size,
        sha256: digest,
        mode,
        executable: mode & 0o111 != 0,
        base_blob: None,
    }))
}

pub(super) fn perform_sync_back(
    record: &WorkspaceRecord,
    system_store: &SystemStorePaths,
    provenance: &IntentProvenance,
    expected: &str,
    authorize: impl Fn() -> Result<()>,
    before_write: impl Fn(usize) -> Result<()>,
) -> std::result::Result<(SyncBackReport, TreeManifest), CowWorkspaceError> {
    let workspace_ref = &record.workspace_ref;
    let host_root = &record.host_root;
    let backing_kind = record.backing_kind;
    let mut intent = journal::Intent::new(host_root, expected)?;
    let (delivery, blobs) = intent.delivery(system_store, workspace_ref)?;
    let current = TreeManifest::scan(&record.tree_path, &record.excludes)?;
    let diff = super::manifest::compute_diff_summary(&record.base_manifest, &current);
    if diff.changed_paths.len() != delivery.changes.len()
        || diff.changed_paths.iter().any(|path| {
            delivery.changes.get(&path.path).is_none_or(|change| {
                !same_optional_entry(
                    change.base.as_ref(),
                    record.base_manifest.entries.get(&path.path),
                ) || change.result.as_ref() != current.entries.get(&path.path)
            })
        })
    {
        return Err(CowWorkspaceError::InvalidInput(
            "workspace changed since handoff".into(),
        ));
    }

    let path = journal::path(system_store, workspace_ref)?;
    let dir = system_store.service("host-mount")?;
    fs::create_dir_all(&dir)?;
    // A single short writer lane covers overlapping grants in this System Store.
    let lane = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("cow-sync.lock"))?;
    lane.lock()?;
    authorize().map_err(|err| CowWorkspaceError::InvalidInput(err.to_string()))?;
    if journal::read(&path)?.is_some_and(|prior| !prior.applied) {
        return Err(CowWorkspaceError::InvalidInput(
            "previous sync requires inspection".into(),
        ));
    }
    let mut actions = Vec::new();
    let mut conflicts = Vec::new();
    for (rel, change) in &delivery.changes {
        let b = change.base.as_ref();
        let w = change.result.as_ref();
        let observed = observe(host_root, rel)?;
        let h = observed.as_ref();
        if w == h {
            continue;
        }
        if h == b {
            actions.push((rel, change, observed));
            continue;
        }
        let reason = match (b, w, h) {
            (None, Some(_), Some(_)) => ConflictReason::CreatedInBoth,
            (Some(_), None, Some(_)) => ConflictReason::DeletedInWorkspaceModifiedOnHost,
            (Some(_), Some(_), None) => ConflictReason::ModifiedInWorkspaceDeletedOnHost,
            _ => ConflictReason::ModifiedInBoth,
        };
        conflicts.push(SyncConflict {
            path: rel.clone(),
            reason,
        });
    }

    if !conflicts.is_empty() {
        return Err(CowWorkspaceError::SyncConflict { conflicts });
    }

    intent.save(&path)?;
    let mut applied_paths = Vec::new();
    let mut deleted_paths = Vec::new();
    for (index, (rel, change, original)) in actions.into_iter().enumerate() {
        before_write(index)?;
        authorize().map_err(|err| CowWorkspaceError::InvalidInput(err.to_string()))?;
        let check = || -> Result<()> {
            authorize()?;
            ensure!(
                observe(host_root, rel)? == original,
                "Host changed during sync, inspect delivery"
            );
            Ok(())
        };
        if let Some(entry) = &change.result {
            apply_put(&blobs, host_root, rel, entry, check)?;
            applied_paths.push(rel.clone());
        } else {
            check()?;
            fs::remove_file(host_root.join(rel))?;
            deleted_paths.push(rel.clone());
        }
    }
    for (rel, change) in &delivery.changes {
        if observe(host_root, rel)? != change.result {
            return Err(CowWorkspaceError::InvalidInput(
                "Host changed during sync, inspect delivery".into(),
            ));
        }
    }

    let audit_record_id = intent.audit_record_id.clone();
    append_sync_audit(
        system_store,
        &SyncAuditRecord {
            audit_record_id: &audit_record_id,
            workspace_ref,
            backing_kind,
            timestamp_ms: now_ms(),
            workstream: &provenance.workstream,
            rollout_ref: &provenance.rollout_ref,
            why: &provenance.why,
            applied_paths: &applied_paths,
            deleted_paths: &deleted_paths,
        },
    )?;

    intent.applied = true;
    intent.save(&path)?;
    Ok((
        SyncBackReport {
            workspace_ref: workspace_ref.clone(),
            applied_paths,
            deleted_paths,
            audit_record_id,
            provenance: provenance.clone(),
        },
        current,
    ))
}

fn validate_host_target_safe(host_root: &Path, rel: &str) -> Result<()> {
    ensure!(host_root.symlink_metadata()?.is_dir(), "invalid Host root");
    let rel_path = Path::new(rel);
    ensure!(
        !rel_path.is_absolute(),
        "sync-back relative path must not be absolute: {rel}"
    );
    let mut current = host_root.to_path_buf();
    let mut components = rel_path.components().peekable();
    while let Some(component) = components.next() {
        let std::path::Component::Normal(part) = component else {
            anyhow::bail!("sync-back path contains invalid component: {rel}");
        };
        current.push(part);
        let is_leaf = components.peek().is_none();
        if !is_leaf {
            match fs::symlink_metadata(&current) {
                Ok(meta) => ensure!(meta.is_dir(), "unsafe parent during sync-back"),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
                Err(err) => return Err(err.into()),
            }
        }
    }
    Ok(())
}

fn apply_put(
    blobs: &Path,
    host_root: &Path,
    rel: &str,
    entry: &ManifestEntry,
    check: impl FnOnce() -> Result<()>,
) -> Result<()> {
    validate_host_target_safe(host_root, rel)?;
    let dst = host_root.join(rel);
    let parent = dst.parent().context("missing target parent")?;
    fs::create_dir_all(parent)?;
    let tmp = tempfile::Builder::new()
        .prefix(".alan-cow-sync-")
        .tempdir_in(parent)?;
    let staged = tmp.path().join("entry");
    match entry {
        ManifestEntry::File {
            mode, sha256, size, ..
        } => {
            let mut input = fs::File::open(blobs.join(sha256))?;
            let mut output = fs::File::create_new(&staged)?;
            std::io::copy(&mut input, &mut output)?;
            let (digest, len) = sha256_file(&staged)?;
            ensure!(
                len == *size && digest == *sha256,
                "damaged delivery content"
            );
            output.set_permissions(fs::Permissions::from_mode(*mode))?;
            output.sync_all()?;
        }
        ManifestEntry::Symlink { target } => std::os::unix::fs::symlink(target, &staged)?,
    }
    check()?;
    fs::rename(staged, dst)?;
    Ok(())
}

fn append_sync_audit(system_store: &SystemStorePaths, record: &SyncAuditRecord<'_>) -> Result<()> {
    let dir = system_store.service("host-mount")?;
    fs::create_dir_all(&dir)?;
    let path = dir.join("cow-sync-audit.jsonl");
    let mut line = serde_json::to_string(record).context("serialize sync audit record")?;
    line.push('\n');
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    file.write_all(line.as_bytes())?;
    file.sync_all()?;
    Ok(())
}
