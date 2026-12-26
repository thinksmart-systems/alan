//! Durable content-addressed `q.lock` persistence and tamper-detection verification
//! (ADR-0074 Phase 2).

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;

use super::events::PackageEventKind;
use super::materializer::{MaterializationManifest, fingerprint, materialize_in_memory};
use super::remote::{
    ParsedPackageRef, RemoteFetchLimits, origin_of_url, parse_package_ref, read_owned_json_file,
    write_owned_json_atomic,
};
use super::sync::record_from_materialization;
use super::tuf::{OFFICIAL_TAP_ALIAS, validate_remote_url, verify_attestation_digest};
use super::types::{PackageCatalog, PackageKind, PackageRecord, PackageState};
use super::wire_docs::{PackageCommandResult, PackageLockDoc, PackageLockEntry};
use super::{PackageService, RootBindingMode};

const LOCK_FILE_NAME: &str = "q.lock";

/// Constructs a canonical [`PackageLockEntry`] from a durable [`PackageRecord`].
pub(super) fn lock_entry_from_record(record: &PackageRecord) -> PackageLockEntry {
    PackageLockEntry {
        id: record.id.clone(),
        package_ref: record.package_ref.clone(),
        ownership: record.kind,
        tap: record.tap.clone(),
        version: record.manifest_version.clone(),
        source_url: record.source_url.clone(),
        commit: record.commit.clone(),
        revision: record.revision.clone(),
        tree_sha256: record.materialized_fingerprint.clone(),
        signer_key_id: record.signer_key_id.clone(),
        attestation: record.attestation.clone(),
        locked_at: Some(record.locked_at.unwrap_or(record.updated_at)),
    }
}

/// Builds a canonical [`PackageLockDoc`] across all currently installed catalog records.
pub(super) fn build_lock_doc(catalog: &PackageCatalog) -> PackageLockDoc {
    let packages = catalog
        .packages
        .values()
        .filter(|record| record.state == PackageState::Installed)
        .map(lock_entry_from_record)
        .collect();
    PackageLockDoc {
        schema_version: 1,
        generation: catalog.generation,
        packages,
    }
}

/// Loads `store_root/q.lock` if present.
pub(super) fn load_lockfile(store_root: &Path) -> Result<Option<PackageLockDoc>> {
    let path = store_root.join(LOCK_FILE_NAME);
    let parsed: Option<PackageLockDoc> = read_owned_json_file(&path, "q.lock")?;
    if let Some(ref doc) = parsed {
        ensure!(doc.schema_version == 1, "unsupported q.lock schema_version");
    }
    Ok(parsed)
}

/// Atomically persists `store_root/q.lock` derived from `catalog`.
pub(super) fn persist_lockfile(
    store_root: &Path,
    catalog: &PackageCatalog,
) -> Result<PackageLockDoc> {
    let doc = build_lock_doc(catalog);
    write_owned_json_atomic(store_root, LOCK_FILE_NAME, &doc).context("persist durable q.lock")?;
    Ok(doc)
}

/// Verifies that every entry in `lock_doc` matches the live verified `catalog` (and vice versa),
/// failing closed on any `tree_sha256`, `revision`, `commit`, `tap`, or `signer_key_id` tamper.
pub(super) fn verify_lockfile_matches_catalog(
    lock_doc: &PackageLockDoc,
    catalog: &PackageCatalog,
) -> Result<()> {
    ensure!(
        lock_doc.schema_version == 1,
        "unsupported q.lock schema_version {}",
        lock_doc.schema_version
    );
    let mut locked_by_id = BTreeMap::new();
    for entry in &lock_doc.packages {
        ensure!(
            locked_by_id.insert(entry.id.as_str(), entry).is_none(),
            "q.lock contains duplicate package entry `{}`",
            entry.id
        );
    }

    for record in catalog
        .packages
        .values()
        .filter(|r| r.state == PackageState::Installed)
    {
        let Some(entry) = locked_by_id.remove(record.id.as_str()) else {
            bail!(
                "q.lock is missing installed package `{}` (lockfile mismatch)",
                record.id
            );
        };
        ensure!(
            entry.tree_sha256 == record.materialized_fingerprint,
            "q.lock tree_sha256 mismatch for `{}` (locked={}, catalog={})",
            record.id,
            entry.tree_sha256,
            record.materialized_fingerprint
        );
        ensure!(
            entry.revision == record.revision,
            "q.lock revision mismatch for `{}` (locked={}, catalog={})",
            record.id,
            entry.revision,
            record.revision
        );
        ensure!(
            entry.tap == record.tap
                && entry.commit == record.commit
                && entry.signer_key_id == record.signer_key_id
                && entry.attestation == record.attestation,
            "q.lock provenance mismatch for `{}`",
            record.id
        );
    }

    if let Some((extra_id, _)) = locked_by_id.into_iter().next() {
        bail!("q.lock references package `{extra_id}` that is not installed in catalog");
    }
    Ok(())
}

impl PackageService {
    /// Verifies and synchronizes installed packages strictly against `q.lock`, failing closed
    /// on any `tree_sha256`, `revision`, signature, or provenance tamper.
    pub(super) fn execute_sync_locked(
        &self,
        request_id: String,
        lock_doc: Option<PackageLockDoc>,
    ) -> Result<PackageCommandResult> {
        let target_lock = match lock_doc {
            Some(doc) => doc,
            None => {
                if let Some(root) = self.store.disk_root()
                    && let Some(on_disk) = load_lockfile(root)?
                {
                    on_disk
                } else {
                    self.lock_doc()?
                }
            }
        };
        ensure!(
            target_lock.schema_version == 1,
            "unsupported q.lock schema_version {}",
            target_lock.schema_version
        );

        let missing_remote: Vec<_> = {
            let _op = self.operation.lock().unwrap_or_else(|e| e.into_inner());
            let _tx = self.refresh()?;
            let catalog = self.cached_catalog();
            let mut missing = Vec::new();
            for entry in &target_lock.packages {
                if let Some(record) = catalog.packages.get(&entry.id) {
                    self.store.verify_revision(record)?;
                    ensure!(
                        record.materialized_fingerprint == entry.tree_sha256
                            && record.revision == entry.revision
                            && record.tap == entry.tap
                            && record.commit == entry.commit
                            && record.signer_key_id == entry.signer_key_id
                            && record.attestation == entry.attestation,
                        "q.lock integrity mismatch for installed package `{}`",
                        entry.id
                    );
                } else {
                    ensure!(
                        entry.ownership == PackageKind::Installed,
                        "q.lock references missing preinstalled package `{}`",
                        entry.id
                    );
                    ensure!(
                        entry.tap.is_some() && entry.source_url.is_some() && entry.commit.is_some(),
                        "missing local-only locked package `{}` cannot be fetched remotely",
                        entry.id
                    );
                    missing.push(entry.clone());
                }
            }
            missing
        };

        let mut fetched_to_commit = Vec::with_capacity(missing_remote.len());
        if !missing_remote.is_empty() {
            let fetcher = self.require_remote_fetcher()?;
            for entry in &missing_remote {
                let tap_alias = entry.tap.as_deref().context("missing tap on lock entry")?;
                let pkg_ref = entry.package_ref.clone().unwrap_or_else(|| {
                    if tap_alias == OFFICIAL_TAP_ALIAS {
                        entry.id.clone()
                    } else {
                        format!(
                            "{tap_alias}/{}",
                            entry
                                .id
                                .strip_prefix(&format!("{tap_alias}-"))
                                .unwrap_or(&entry.id)
                        )
                    }
                });
                let parsed = parse_package_ref(&pkg_ref)?;
                ensure!(
                    parsed.installed_id == entry.id,
                    "q.lock entry id `{}` disagrees with package_ref `{pkg_ref}`",
                    entry.id
                );
                let (target, signer_key_id) =
                    {
                        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        let tap = state.taps.get(tap_alias).with_context(|| {
                            format!("locked tap `{tap_alias}` is not registered")
                        })?;
                        ensure!(tap.trusted, "locked tap `{tap_alias}` is not TOFU-trusted");
                        super::staging_ops::ensure_tap_fresh(tap, Utc::now())?;
                        let targets = tap.targets.as_ref().with_context(|| {
                            format!("locked tap `{tap_alias}` has not been synced")
                        })?;
                        let target = targets
                        .packages
                        .get(&parsed.target_id)
                        .with_context(|| {
                            format!(
                                "locked package `{pkg_ref}` missing from signed tap `{tap_alias}`"
                            )
                        })?
                        .clone();
                        let signer = tap
                            .targets_signer_key_id
                            .clone()
                            .context("tap signer key missing")?;
                        (target, signer)
                    };
                ensure!(
                    target.tree_sha256 == entry.tree_sha256
                        && target.commit == entry.commit.as_deref().unwrap_or(""),
                    "signed tap target for `{pkg_ref}` disagrees with q.lock digest/commit"
                );
                if let Some(expected_signer) = entry.signer_key_id.as_deref() {
                    ensure!(
                        signer_key_id == expected_signer,
                        "signer_key_id mismatch for `{pkg_ref}` (locked={expected_signer}, actual={signer_key_id})"
                    );
                }

                let url = entry.source_url.as_deref().unwrap_or(&target.artifact_url);
                validate_remote_url(url, "q.lock source_url")?;
                let origin = origin_of_url(url)?;
                let snapshot = fetcher.fetch_package_snapshot(
                    url,
                    &origin,
                    entry.commit.as_deref(),
                    &RemoteFetchLimits::default(),
                )?;
                let revision = fingerprint(&snapshot)?;
                let (_files, mut materialization) = materialize_in_memory(&snapshot)?;
                ensure!(
                    materialization.tree_fingerprint == entry.tree_sha256,
                    "q.lock tree_sha256 tamper detected for `{}` (locked={}, fetched={})",
                    entry.id,
                    entry.tree_sha256,
                    materialization.tree_fingerprint
                );
                ensure!(
                    revision == entry.revision,
                    "q.lock revision mismatch for `{}` (locked={}, fetched={revision})",
                    entry.id,
                    entry.revision
                );
                if let Some(att) = target.attestation.as_ref()
                    && let Some(att_url) = att.url.as_deref()
                {
                    let att_origin = origin_of_url(att_url)?;
                    let bytes = fetcher.fetch_bytes(
                        att_url,
                        &att_origin,
                        &RemoteFetchLimits::metadata(),
                    )?;
                    let actual_att = verify_attestation_digest(att, &bytes)?;
                    if let Some(locked_att) = entry.attestation.as_deref() {
                        ensure!(
                            actual_att == locked_att,
                            "q.lock attestation digest mismatch"
                        );
                    }
                }
                materialization.source_kind = "tap".to_string();
                fetched_to_commit.push((
                    entry.clone(),
                    parsed,
                    snapshot,
                    revision,
                    materialization,
                    signer_key_id,
                ));
            }
        }

        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let now = Utc::now();
        let current = self.cached_catalog();
        let mut prospective = current.clone();
        let mut planned = Vec::with_capacity(fetched_to_commit.len());
        for (entry, parsed, snapshot, revision, materialization, signer_key_id) in fetched_to_commit
        {
            ensure!(
                !current.packages.contains_key(&entry.id),
                "package `{}` changed concurrently during sync_locked; retry",
                entry.id
            );
            let record = locked_record(
                &entry,
                &parsed,
                revision,
                materialization,
                &signer_key_id,
                now,
            );
            prospective
                .packages
                .insert(record.id.clone(), record.clone());
            planned.push((entry, parsed, snapshot, record, signer_key_id));
        }
        // Validate the complete prospective catalog before publishing ANY record, so a rejected
        // lock never mutates the installed catalog, `q.lock`, or the event stream.
        verify_lockfile_matches_catalog(&target_lock, &prospective)?;

        let mut installed_records = Vec::with_capacity(planned.len());
        for (entry, parsed, snapshot, planned_record, signer_key_id) in planned {
            let mat = self
                .store
                .materialize(&entry.id, &planned_record.revision, &snapshot)?;
            ensure!(
                mat.tree_fingerprint == entry.tree_sha256,
                "materialized tree_sha256 mismatch for `{}`",
                entry.id
            );
            let record = locked_record(
                &entry,
                &parsed,
                planned_record.revision,
                mat,
                &signer_key_id,
                now,
            );
            self.publish_record(record.clone())?;
            self.events.emit_detailed(
                PackageEventKind::Installed,
                &record.id,
                Some(record.revision.clone()),
                Some(RootBindingMode::Catalog),
                None,
                record.tap.clone(),
                Some("synced from q.lock".to_string()),
            );
            installed_records.push(record);
        }

        let final_catalog = self.cached_catalog();
        verify_lockfile_matches_catalog(&target_lock, &final_catalog)?;

        let mut res = PackageCommandResult::base(
            request_id,
            true,
            "sync_locked",
            format!(
                "verified and synced {} locked package(s)",
                target_lock.packages.len()
            ),
        );
        res.packages = installed_records;
        res.catalog = Some(final_catalog);
        Ok(res)
    }
}

/// Builds the durable [`PackageRecord`] committed for one verified `q.lock` entry.
fn locked_record(
    entry: &PackageLockEntry,
    parsed: &ParsedPackageRef,
    revision: String,
    materialization: MaterializationManifest,
    signer_key_id: &str,
    now: chrono::DateTime<Utc>,
) -> PackageRecord {
    let mut record = record_from_materialization(
        entry.id.clone(),
        revision,
        PackageKind::Installed,
        0,
        now,
        now,
        materialization,
    );
    record.source_kind = "tap".to_string();
    record.tap = Some(parsed.tap.clone());
    record.package_ref = Some(parsed.display_ref.clone());
    record.source_url = entry.source_url.clone();
    record.commit = entry.commit.clone();
    record.signer_key_id = Some(signer_key_id.to_string());
    record.attestation = entry.attestation.clone();
    record.locked_at = entry.locked_at.or(Some(now));
    record
}
