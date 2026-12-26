//! Read-only `/mnt/package` view projection and manual-tree accessors for [`PackageService`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path};

use alan_ap::FileServer;
use anyhow::{Context, Result, bail, ensure};

use super::backend::PackageLeaseContent;
use super::lockfile;
use super::remote::StagedReviewKind;
use super::root_bindings::{RootBindingMode, RootPackageBinding};
use super::types::PackageRecord;
use super::wire_docs::{
    PackageCommandResult, PackageLockDoc, PackageManifestDoc, PackageProvenance, PackageStatusDoc,
};
use super::{PackageReferenceLease, PackageService, validate_package_id};

impl PackageReferenceLease {
    /// Serves only this package's materialized manuals (`<manual_id>/...`) as a read-only FileServer
    /// suitable for mounting at `/man/<pkg>`.
    pub fn manuals_file_server(&self) -> Result<std::sync::Arc<dyn FileServer>> {
        let mut files = BTreeMap::new();
        for manual in &self.record.facets.manuals {
            collect_manual_root_files(&self.content, &manual.skill_id, &manual.root, &mut files)?;
        }
        let memfs = alan_ap::reference::MemFs::try_with_read_only_tree(files)
            .map_err(|error| anyhow::anyhow!("invalid package manuals tree: {error:?}"))?;
        Ok(std::sync::Arc::new(memfs))
    }
}

impl PackageService {
    pub(super) fn results_snapshot(&self) -> BTreeMap<String, PackageCommandResult> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .results
            .clone()
    }

    pub(super) fn status_line(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status
            .clone()
    }

    /// Builds the `/mnt/package/lock` document across all cataloged packages.
    pub fn lock_doc(&self) -> Result<PackageLockDoc> {
        let catalog = self.catalog()?;
        Ok(lockfile::build_lock_doc(&catalog))
    }

    /// Builds `/mnt/package/installed/<pkg>/manifest.json`.
    pub fn package_manifest_doc(&self, package_id: &str) -> Result<PackageManifestDoc> {
        validate_package_id(package_id)?;
        let catalog = self.catalog()?;
        let record = catalog
            .packages
            .get(package_id)
            .with_context(|| format!("package `{package_id}` is not installed"))?;
        Ok(record.manifest_doc())
    }

    /// Builds `/mnt/package/installed/<pkg>/provenance.json`.
    pub fn package_provenance_doc(&self, package_id: &str) -> Result<PackageProvenance> {
        validate_package_id(package_id)?;
        let catalog = self.catalog()?;
        let record = catalog
            .packages
            .get(package_id)
            .with_context(|| format!("package `{package_id}` is not installed"))?;
        Ok(record.provenance())
    }

    /// Builds `/mnt/package/installed/<pkg>/binding.json`.
    pub fn package_binding_doc(&self, package_id: &str) -> Result<RootPackageBinding> {
        validate_package_id(package_id)?;
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        let catalog = self.cached_catalog();
        let record = catalog
            .packages
            .get(package_id)
            .with_context(|| format!("package `{package_id}` is not installed"))?;
        let bindings = self.load_bindings_under_lock()?;
        Ok(bindings
            .get(package_id)
            .cloned()
            .unwrap_or_else(|| RootPackageBinding::catalog_default(package_id, record.updated_at)))
    }

    /// Builds `/mnt/package/installed/<pkg>/status` with opaque boolean secret readiness.
    pub fn package_status_doc(&self, package_id: &str) -> Result<PackageStatusDoc> {
        validate_package_id(package_id)?;
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        let catalog = self.cached_catalog();
        let record = catalog
            .packages
            .get(package_id)
            .with_context(|| format!("package `{package_id}` is not installed"))?;
        let bindings = self.load_bindings_under_lock()?;
        let binding_mode = bindings
            .get(package_id)
            .map(|b| b.mode)
            .unwrap_or(RootBindingMode::Catalog);
        let probe = self
            .credential_probe
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let pending_upgrade_id = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .staged
            .values()
            .find(|entry| {
                entry.review.kind == StagedReviewKind::Upgrade
                    && entry.review.package_id == package_id
            })
            .map(|entry| entry.review.staged_id.clone());
        Ok(record.status_doc_with_pending_upgrade(
            binding_mode,
            probe.as_deref(),
            pending_upgrade_id,
        ))
    }

    /// Reads all UTF-8 manual files for `record` relative to `/man/<pkg>/` (`<manual_id>/<file>`).
    pub(super) fn read_package_manual_texts_locked(
        &self,
        record: &PackageRecord,
    ) -> Result<BTreeMap<String, String>> {
        let content = self.store.lease_content(&record.id, &record.revision)?;
        let mut raw_files = BTreeMap::new();
        for manual in &record.facets.manuals {
            collect_manual_root_files(&content, &manual.skill_id, &manual.root, &mut raw_files)?;
        }
        let mut texts = BTreeMap::new();
        for (path, bytes) in raw_files {
            if let Ok(text) = String::from_utf8(bytes) {
                texts.insert(path, text);
            }
        }
        Ok(texts)
    }

    /// Lists all relative manual file paths under `/mnt/package/installed/<pkg>/man/`.
    pub(super) fn package_manual_files(&self, package_id: &str) -> Result<BTreeSet<String>> {
        validate_package_id(package_id)?;
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        let catalog = self.cached_catalog();
        let record = catalog
            .packages
            .get(package_id)
            .with_context(|| format!("package `{package_id}` is not installed"))?;
        let content = self.store.lease_content(&record.id, &record.revision)?;
        let mut files = BTreeMap::new();
        for manual in &record.facets.manuals {
            collect_manual_root_files(&content, &manual.skill_id, &manual.root, &mut files)?;
        }
        Ok(files.into_keys().collect())
    }

    /// Reads one UTF-8/byte manual file relative to `/mnt/package/installed/<pkg>/man/`.
    pub(super) fn read_package_manual_file(
        &self,
        package_id: &str,
        relative_path: &str,
    ) -> Result<Vec<u8>> {
        validate_package_id(package_id)?;
        let (manual_id, sub_rel) = relative_path
            .split_once('/')
            .context("manual file path must be `<manual_id>/<file>`")?;
        let rel_path = Path::new(sub_rel);
        ensure!(
            !rel_path.is_absolute()
                && !sub_rel.is_empty()
                && rel_path
                    .components()
                    .all(|component| matches!(component, Component::Normal(_))),
            "invalid manual relative path"
        );
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        let catalog = self.cached_catalog();
        let record = catalog
            .packages
            .get(package_id)
            .with_context(|| format!("package `{package_id}` is not installed"))?;
        let manual = record
            .facets
            .manuals
            .iter()
            .find(|item| item.skill_id == manual_id)
            .with_context(|| format!("manual `{manual_id}` not found in `{package_id}`"))?;
        let content = self.store.lease_content(&record.id, &record.revision)?;
        match content {
            PackageLeaseContent::Disk(content_root) => {
                let canonical_root = fs::canonicalize(&content_root)?;
                let target = content_root.join(&manual.root).join(rel_path);
                let canonical_target = fs::canonicalize(&target)?;
                ensure!(
                    canonical_target.starts_with(&canonical_root) && canonical_target.is_file(),
                    "manual path escapes immutable package revision"
                );
                Ok(fs::read(&canonical_target)?)
            }
            PackageLeaseContent::InMemory(files) => {
                let full_key = format!("{}/{sub_rel}", manual.root.trim_matches('/'));
                files
                    .get(&full_key)
                    .cloned()
                    .with_context(|| format!("manual file `{relative_path}` not found"))
            }
        }
    }
}

fn collect_manual_root_files(
    content: &PackageLeaseContent,
    manual_id: &str,
    manual_root: &str,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    match content {
        PackageLeaseContent::Disk(content_root) => {
            let canonical_content = fs::canonicalize(content_root)?;
            let root = content_root.join(manual_root);
            let canonical_root = fs::canonicalize(&root)?;
            ensure!(
                canonical_root.starts_with(&canonical_content) && canonical_root.is_dir(),
                "manual root `{manual_root}` escapes immutable revision"
            );
            let mut pending = vec![canonical_root.clone()];
            while let Some(dir) = pending.pop() {
                let mut entries = fs::read_dir(&dir)?.collect::<std::io::Result<Vec<_>>>()?;
                entries.sort_by_key(|entry| entry.file_name());
                for entry in entries {
                    let path = entry.path();
                    let meta = fs::symlink_metadata(&path)?;
                    ensure!(
                        !meta.file_type().is_symlink(),
                        "manual directory contains symlink"
                    );
                    if meta.is_dir() {
                        pending.push(path);
                    } else if meta.is_file() {
                        let rel = path.strip_prefix(&canonical_root)?;
                        let rel_str = rel
                            .components()
                            .map(|c| match c {
                                Component::Normal(s) => s
                                    .to_str()
                                    .map(str::to_string)
                                    .context("manual path is not UTF-8"),
                                _ => bail!("invalid manual relative path"),
                            })
                            .collect::<Result<Vec<_>>>()?
                            .join("/");
                        out.insert(format!("{manual_id}/{rel_str}"), fs::read(&path)?);
                    }
                }
            }
            Ok(())
        }
        PackageLeaseContent::InMemory(files) => {
            let prefix = format!("{}/", manual_root.trim_matches('/'));
            for (path, bytes) in files.iter() {
                if let Some(rel) = path.strip_prefix(&prefix) {
                    out.insert(format!("{manual_id}/{rel}"), bytes.clone());
                }
            }
            Ok(())
        }
    }
}
