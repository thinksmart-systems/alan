//! Atomic multi-package sync transactions and record construction helpers for [`PackageService`].

use std::collections::BTreeSet;

use anyhow::{Result, ensure};

use super::diff::compute_capability_diff;
use super::events::PackageEventKind;
use super::hygiene::diff_manual_trees;
use super::materializer::{MaterializationManifest, fingerprint, materialize_in_memory};
use super::remote::StagedRequester;
use super::risk::analyze_runner_pinning;
use super::staging_ops::extract_manual_texts_from_content;
use super::types::{PackageKind, PackageRecord, PackageState};
use super::wire_docs::{PackageCommandResult, PackageSyncEntry};
use super::{MAX_PACKAGES, PackageService, RootBindingMode};

impl PackageService {
    pub(super) fn sync(
        &self,
        request_id: String,
        packages: Vec<PackageSyncEntry>,
        prune: bool,
    ) -> Result<PackageCommandResult> {
        self.sync_entries(request_id, packages, prune, None, None)
    }

    pub(super) fn sync_entries(
        &self,
        request_id: String,
        packages: Vec<PackageSyncEntry>,
        prune: bool,
        source_kind_override: Option<&str>,
        action_override: Option<&str>,
    ) -> Result<PackageCommandResult> {
        let current = self.cached_catalog();
        let default_action = action_override.unwrap_or("sync");
        if packages.is_empty() && !prune {
            for record in current.packages.values() {
                self.store.verify_revision(record)?;
            }
            self.store.gc_unreferenced_revisions(&current)?;
            let mut res = PackageCommandResult::base(
                request_id,
                true,
                default_action,
                format!("synced ({} packages)", current.packages.len()),
            );
            res.catalog = Some(current);
            return Ok(res);
        }

        let bindings = self.load_bindings_under_lock()?;
        let now = chrono::Utc::now();
        let mut seen = BTreeSet::new();
        let mut prepared = Vec::with_capacity(packages.len());
        let mut pending_holds = Vec::new();
        let mut pinning_notes = Vec::new();

        // Validate, preview, and classify every entry before staging holds or mutating catalog.
        for entry in packages {
            ensure!(
                seen.insert(entry.package_id.clone()),
                "sync contains duplicate package id `{}`",
                entry.package_id
            );
            let existing = current.packages.get(&entry.package_id).cloned();
            if let Some(ref record) = existing {
                ensure!(
                    record.kind == PackageKind::Installed,
                    "preinstalled package `{}` cannot be modified by operator sync",
                    entry.package_id
                );
                ensure!(
                    record.state == PackageState::Installed,
                    "retiring package `{}` cannot be synced until leases release",
                    entry.package_id
                );
            }
            let revision = fingerprint(&entry.snapshot)?;
            let unchanged_revision = existing
                .as_ref()
                .is_some_and(|prev| prev.revision == revision);
            if !unchanged_revision || source_kind_override.is_some() {
                let (preview_files, preview_mat) = materialize_in_memory(&entry.snapshot)?;
                let pkg_pinning = analyze_runner_pinning(&preview_mat.facets, &preview_files);
                pinning_notes.extend(pkg_pinning.clone());

                if let Some(ref prev) = existing
                    && !unchanged_revision
                {
                    let is_bound = bindings
                        .get(&entry.package_id)
                        .is_some_and(|binding| binding.mode != RootBindingMode::Catalog);
                    let mut preview_record = record_from_materialization(
                        entry.package_id.clone(),
                        revision.clone(),
                        PackageKind::Installed,
                        prev.reference_count,
                        prev.created_at,
                        now,
                        preview_mat,
                    );
                    if let Some(sk) = source_kind_override {
                        preview_record.source_kind = sk.to_string();
                    }
                    let old_bill = prev.facets.capability_bill(&prev.risk_flags);
                    let new_bill = preview_record
                        .facets
                        .capability_bill(&preview_record.risk_flags);
                    let diff = compute_capability_diff(&old_bill, &new_bill);
                    if diff.expands_authority && is_bound {
                        let old_manuals = self.read_package_manual_texts_locked(prev)?;
                        let new_manuals = extract_manual_texts_from_content(
                            &preview_record.facets,
                            &preview_files,
                        );
                        let manual_diffs = diff_manual_trees(&old_manuals, &new_manuals);
                        pending_holds.push((
                            preview_record,
                            entry.snapshot,
                            diff,
                            manual_diffs,
                            pkg_pinning,
                        ));
                        continue;
                    }
                }
            }
            prepared.push((entry, existing, revision));
        }

        let mut held_reviews = Vec::with_capacity(pending_holds.len());
        let mut last_hold_message = None;
        let mut last_hold_diff = None;
        let mut last_hold_manual_diffs = Vec::new();
        for (candidate_record, snapshot, diff, manual_diffs, pkg_pinning) in pending_holds {
            let held = self.hold_expanding_upgrade_locked(
                request_id.clone(),
                candidate_record,
                snapshot,
                diff,
                manual_diffs,
                pkg_pinning,
                StagedRequester::Operator,
            )?;
            last_hold_message = Some(held.message);
            if let Some(review) = held.staged_review {
                held_reviews.push(review);
            }
            last_hold_diff = held.capability_diff;
            last_hold_manual_diffs = held.manual_diffs;
        }

        let removed_ids: Vec<String> = if prune {
            current
                .packages
                .iter()
                .filter(|(id, record)| {
                    record.kind == PackageKind::Installed && !seen.contains(id.as_str())
                })
                .map(|(id, _)| id.clone())
                .collect()
        } else {
            Vec::new()
        };

        if prepared.is_empty() && removed_ids.is_empty() && !held_reviews.is_empty() {
            let hold_msg = if held_reviews.len() == 1 && source_kind_override.is_none() {
                last_hold_message
                    .unwrap_or_else(|| "upgrade held pending permission diff review".to_string())
            } else if source_kind_override == Some("mcp_json") {
                format!(
                    "held {} expanding mcp upgrade(s) pending permission diff review",
                    held_reviews.len()
                )
            } else {
                format!(
                    "held {} expanding upgrade(s) pending permission diff review",
                    held_reviews.len()
                )
            };
            let mut held_res =
                PackageCommandResult::base(request_id, true, "upgrade_held", hold_msg);
            held_res.catalog = Some(current);
            if held_reviews.len() == 1 {
                held_res.capability_diff = last_hold_diff;
                held_res.manual_diffs = last_hold_manual_diffs;
            }
            held_res.staged_review = held_reviews.first().cloned();
            held_res.staged_reviews = held_reviews;
            held_res.pinning_notes = pinning_notes;
            return Ok(held_res);
        }

        let mut next = current.clone();
        let mut touched_events: Vec<(PackageEventKind, String, String)> = Vec::new();
        let mut touched_ids = Vec::new();
        let mut single_record = None;
        let mut updated_records = Vec::new();
        let single_message = if action_override == Some("import_mcp_json") {
            format!("imported {} mcp package(s)", prepared.len())
        } else if prepared.len() == 1 && !prune && held_reviews.is_empty() {
            let (_, ref existing, ref rev) = prepared[0];
            match existing {
                Some(rec) if &rec.revision == rev => "already current".to_string(),
                Some(_) => "upgraded".to_string(),
                None => "installed".to_string(),
            }
        } else {
            format!("synced ({} packages)", prepared.len())
        };

        let materialize_result: Result<()> = (|| {
            for (entry, existing, revision) in prepared {
                if let Some(ref prev) = existing
                    && prev.revision == revision
                {
                    let mut record = prev.clone();
                    if let Some(sk) = source_kind_override
                        && record.source_kind != sk
                    {
                        record.source_kind = sk.to_string();
                        next.packages.insert(entry.package_id, record.clone());
                    }
                    single_record = Some(record.clone());
                    updated_records.push(record);
                    continue;
                }
                let materialization =
                    self.store
                        .materialize(&entry.package_id, &revision, &entry.snapshot)?;
                let event_kind = if existing.is_some() {
                    PackageEventKind::Upgraded
                } else {
                    PackageEventKind::Installed
                };
                let mut record = record_from_materialization(
                    entry.package_id.clone(),
                    revision.clone(),
                    PackageKind::Installed,
                    existing.as_ref().map_or(0, |r| r.reference_count),
                    existing.as_ref().map_or(now, |r| r.created_at),
                    now,
                    materialization,
                );
                if let Some(sk) = source_kind_override {
                    record.source_kind = sk.to_string();
                }
                touched_ids.push(entry.package_id.clone());
                touched_events.push((event_kind, entry.package_id.clone(), revision));
                single_record = Some(record.clone());
                updated_records.push(record.clone());
                next.packages.insert(entry.package_id, record);
            }
            Ok(())
        })();

        if let Err(error) = materialize_result {
            let _ = self.store.gc_unreferenced_revisions(&current);
            return Err(error);
        }

        let mut staged_removals = Vec::new();
        let mut pruned_events = Vec::new();
        let mut pruned_ids = Vec::new();
        for removed_id in removed_ids {
            if let Some(existing) = next.packages.get(&removed_id).cloned() {
                pruned_ids.push(removed_id.clone());
                if existing.reference_count > 0 {
                    let mut retiring = existing;
                    retiring.state = PackageState::Retiring;
                    pruned_events.push((
                        PackageEventKind::Retiring,
                        removed_id.clone(),
                        retiring.revision.clone(),
                    ));
                    next.packages.insert(removed_id, retiring);
                } else {
                    pruned_events.push((
                        PackageEventKind::Uninstalled,
                        removed_id.clone(),
                        existing.revision,
                    ));
                    next.packages.remove(&removed_id);
                    if let Some(staged) = self.store.stage_package_revisions(&removed_id)? {
                        staged_removals.push((removed_id, staged));
                    }
                }
            }
        }

        ensure!(
            next.packages.len() <= MAX_PACKAGES,
            "package catalog is full"
        );
        if next.packages != current.packages {
            next.generation = next.generation.saturating_add(1);
            if let Err(error) = self.store.persist_catalog(&next) {
                for (_, staged) in &staged_removals {
                    let _ = self.store.rollback_staged_package_revisions(
                        Some(staged),
                        anyhow::anyhow!("sync rollback"),
                    );
                }
                let _ = self.store.gc_unreferenced_revisions(&current);
                return Err(error);
            }
            self.state.lock().unwrap_or_else(|e| e.into_inner()).catalog = next.clone();
            if let Some(root) = self.store.disk_root() {
                super::lockfile::persist_lockfile(root, &next)?;
            }
            for (removed_id, staged) in staged_removals {
                self.store.discard_staged_package_revisions(Some(staged));
                self.store.remove_in_memory_revisions(&removed_id);
            }
            for removed_id in &pruned_ids {
                self.unbind_after_uninstall_locked(removed_id)?;
                let _ = self.clear_pending_upgrades_for_locked(removed_id);
            }
            for id in &touched_ids {
                self.clear_pending_upgrades_for_locked(id)?;
                self.gc_package_revisions_after_commit(id, "sync package");
            }
            for (kind, id, rev) in touched_events.into_iter().chain(pruned_events) {
                self.events.emit(kind, id, Some(rev), None, None);
            }
        }

        let final_message = if held_reviews.is_empty() {
            single_message
        } else {
            format!(
                "{single_message}; held {} expanding upgrade(s) pending review",
                held_reviews.len()
            )
        };
        let mut res = PackageCommandResult::base(request_id, true, default_action, final_message);
        res.package = single_record;
        res.packages = updated_records;
        res.catalog = Some(next);
        if !held_reviews.is_empty() {
            res.staged_review = held_reviews.first().cloned();
            res.staged_reviews = held_reviews;
        }
        res.pinning_notes = pinning_notes;
        Ok(res)
    }
}

pub(super) fn record_from_materialization(
    id: String,
    revision: String,
    kind: PackageKind,
    reference_count: u64,
    created_at: chrono::DateTime<chrono::Utc>,
    updated_at: chrono::DateTime<chrono::Utc>,
    materialization: MaterializationManifest,
) -> PackageRecord {
    let source_kind = if kind == PackageKind::Preinstalled {
        "preinstalled".to_string()
    } else {
        materialization.source_kind
    };
    PackageRecord {
        id,
        revision,
        kind,
        state: PackageState::Installed,
        materializer_version: materialization.materializer_version,
        materialized_fingerprint: materialization.tree_fingerprint,
        facets: materialization.facets,
        risk_flags: materialization.risk_flags,
        reference_count,
        created_at,
        updated_at,
        manifest_version: materialization.manifest_version,
        description: materialization.description,
        source_kind,
        source_name: materialization.source_name,
        tap: None,
        package_ref: None,
        source_url: None,
        commit: None,
        signer_key_id: None,
        attestation: None,
        locked_at: Some(updated_at),
    }
}
