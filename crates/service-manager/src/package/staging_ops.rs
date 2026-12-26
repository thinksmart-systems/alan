//! Phase 2 remote staging/install/upgrade lifecycle, CapabilityDiff fail-closed holding,
//! explicit human approval/rejection, and `q.lock` tamper-verified sync (ADR-0074).

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;

use super::diff::{CapabilityDiff, compute_capability_diff};
use super::events::PackageEventKind;
use super::hygiene::{ManualFileDiff, diff_manual_trees};
use super::materializer::{MaterializationManifest, fingerprint, materialize_in_memory};
use super::remote::{
    ParsedPackageRef, RemoteFetchLimits, StagedPackageReview, StagedRequester, StagedReviewKind,
    StoredStagedEntry, StoredTapRecord, origin_of_url, parse_package_ref, persist_staged_store,
};
use super::risk::{RunnerPinningNote, analyze_runner_pinning};
use super::sync::record_from_materialization;
use super::tuf::{OFFICIAL_TAP_ALIAS, TapTargetEntry, verify_attestation_digest};
use super::{
    MAX_PACKAGES, PackageCatalog, PackageCommandResult, PackageKind, PackageRecord, PackageService,
    PackageSnapshot, PackageState, RootBindingMode,
};

struct VerifiedRemoteCandidate {
    parsed: ParsedPackageRef,
    target: TapTargetEntry,
    signer_key_id: String,
    attestation: Option<String>,
    snapshot: PackageSnapshot,
    revision: String,
    materialization: MaterializationManifest,
    manual_texts: BTreeMap<String, String>,
    pinning_notes: Vec<RunnerPinningNote>,
}

impl PackageService {
    /// Lists all pending human-review staged installs and held upgrades.
    pub fn list_staged_reviews(&self) -> Result<Vec<StagedPackageReview>> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(state.staged.values().map(|e| e.review.clone()).collect())
    }

    /// Returns one pending [`StagedPackageReview`] by `staged_id`.
    pub fn staged_review(&self, staged_id: &str) -> Result<StagedPackageReview> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .staged
            .get(staged_id)
            .map(|e| e.review.clone())
            .with_context(|| format!("staged review `{staged_id}` not found"))
    }

    /// Returns the currently held upgrade review for `package_id`, if any.
    pub fn pending_upgrade_for(&self, package_id: &str) -> Option<StagedPackageReview> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.refresh();
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .staged
            .values()
            .find(|entry| {
                entry.review.kind == StagedReviewKind::Upgrade
                    && entry.review.package_id == package_id
            })
            .map(|entry| entry.review.clone())
    }

    pub(super) fn staged_ids_snapshot(&self) -> Vec<String> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.refresh();
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.staged.keys().cloned().collect()
    }

    fn fetch_and_verify_remote_candidate_unlocked(
        &self,
        package_ref: &str,
        expected_upgrade: Option<bool>,
    ) -> Result<VerifiedRemoteCandidate> {
        let parsed = parse_package_ref(package_ref)?;
        let (target, signer_key_id) = {
            let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
            let _tx = self.refresh()?;
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let is_upgrade = expected_upgrade
                .unwrap_or_else(|| state.catalog.packages.contains_key(&parsed.installed_id));
            let tap = state.taps.get(&parsed.tap).with_context(|| {
                format!(
                    "tap `{}` is not registered (unqualified package names resolve only in `{OFFICIAL_TAP_ALIAS}`)",
                    parsed.tap
                )
            })?;
            ensure!(
                tap.trusted,
                "tap `{}` awaits TOFU fingerprint approval and cannot be installed from",
                parsed.tap
            );
            ensure_tap_fresh(tap, Utc::now())?;
            ensure_no_tap_shadowing(&parsed, &state.catalog, &state.taps, is_upgrade)?;
            let targets = tap.targets.as_ref().with_context(|| {
                format!(
                    "tap `{}` has not been synced yet; run `tap_sync` first",
                    parsed.tap
                )
            })?;
            let target = targets
                .packages
                .get(&parsed.target_id)
                .with_context(|| {
                    format!(
                        "package `{}` not found in signed tap `{}`",
                        parsed.target_id, parsed.tap
                    )
                })?
                .clone();
            let signer = tap
                .targets_signer_key_id
                .clone()
                .context("tap targets signer key id is missing")?;
            (target, signer)
        };

        let fetcher = self.require_remote_fetcher()?;
        let artifact_origin = origin_of_url(&target.artifact_url)?;
        let snapshot = fetcher.fetch_package_snapshot(
            &target.artifact_url,
            &artifact_origin,
            Some(&target.commit),
            &RemoteFetchLimits::default(),
        )?;

        let attestation = if let Some(att) = target.attestation.as_ref() {
            if let Some(att_url) = att.url.as_deref() {
                let att_origin = origin_of_url(att_url)?;
                let bytes =
                    fetcher.fetch_bytes(att_url, &att_origin, &RemoteFetchLimits::metadata())?;
                Some(verify_attestation_digest(att, &bytes)?)
            } else {
                Some(att.digest.clone())
            }
        } else {
            None
        };

        let revision = fingerprint(&snapshot)?;
        let (files, mut materialization) = materialize_in_memory(&snapshot)?;
        ensure!(
            materialization.tree_fingerprint == target.tree_sha256,
            "artifact tree_sha256 mismatch for `{}` (signed={}, actual={})",
            parsed.display_ref,
            target.tree_sha256,
            materialization.tree_fingerprint
        );
        materialization.source_kind = "tap".to_string();
        let manual_texts = extract_manual_texts_from_content(&materialization.facets, &files);
        let pinning_notes = analyze_runner_pinning(&materialization.facets, &files);

        Ok(VerifiedRemoteCandidate {
            parsed,
            target,
            signer_key_id,
            attestation,
            snapshot,
            revision,
            materialization,
            manual_texts,
            pinning_notes,
        })
    }

    /// Stages a verified signed remote package for human review without mutating the catalog.
    pub(super) fn execute_stage_remote(
        &self,
        request_id: String,
        package_ref: String,
        requested_by: StagedRequester,
    ) -> Result<PackageCommandResult> {
        let candidate = self.fetch_and_verify_remote_candidate_unlocked(&package_ref, None)?;

        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let catalog = self.cached_catalog();
        let existing = catalog
            .packages
            .get(&candidate.parsed.installed_id)
            .cloned();

        let now = Utc::now();
        let preview_record = record_from_remote_materialization(
            &candidate,
            candidate.materialization.clone(),
            0,
            now,
            now,
        );
        let manifest_doc = preview_record.manifest_doc();
        let capability_bill = manifest_doc.capability_bill.clone();

        let (kind, capability_diff, manual_diffs) = if let Some(ref old_rec) = existing {
            let old_bill = old_rec.facets.capability_bill(&old_rec.risk_flags);
            let diff = compute_capability_diff(&old_bill, &capability_bill);
            let old_manuals = self.read_package_manual_texts_locked(old_rec)?;
            let man_diffs = diff_manual_trees(&old_manuals, &candidate.manual_texts);
            (StagedReviewKind::Upgrade, Some(diff), man_diffs)
        } else {
            (StagedReviewKind::Install, None, Vec::new())
        };

        let staged_id = format!("stg-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let review = StagedPackageReview {
            staged_id: staged_id.clone(),
            kind,
            package_id: candidate.parsed.installed_id.clone(),
            package_ref: Some(candidate.parsed.display_ref.clone()),
            tap: Some(candidate.parsed.tap.clone()),
            version: preview_record
                .manifest_version
                .clone()
                .or_else(|| Some(candidate.target.version.clone())),
            source_url: Some(candidate.target.artifact_url.clone()),
            commit: Some(candidate.target.commit.clone()),
            revision: candidate.revision.clone(),
            tree_sha256: candidate.materialization.tree_fingerprint.clone(),
            signer_key_id: Some(candidate.signer_key_id.clone()),
            attestation: candidate.attestation.clone(),
            requested_by,
            manifest: manifest_doc.clone(),
            capability_bill,
            capability_diff: capability_diff.clone(),
            manual_diffs: manual_diffs.clone(),
            pinning_notes: candidate.pinning_notes.clone(),
            created_at: now,
        };

        if review.kind == StagedReviewKind::Upgrade {
            self.clear_pending_upgrades_for_locked(&review.package_id)?;
        }
        self.insert_staged_entry_locked(StoredStagedEntry {
            review: review.clone(),
            snapshot: candidate.snapshot,
        })?;
        self.events.emit_detailed(
            PackageEventKind::StagedForReview,
            &review.package_id,
            Some(review.revision.clone()),
            None,
            Some(staged_id),
            review.tap.clone(),
            Some(format!(
                "staged `{}` awaiting human approval",
                review.package_id
            )),
        );

        let mut res = PackageCommandResult::base(
            request_id,
            true,
            "stage_remote",
            format!(
                "staged `{}` ({}) for human review",
                review.package_id, review.staged_id
            ),
        );
        res.package = Some(preview_record);
        res.staged_manifests = vec![manifest_doc];
        res.staged_review = Some(review);
        res.capability_diff = capability_diff;
        res.manual_diffs = manual_diffs;
        res.pinning_notes = candidate.pinning_notes;
        Ok(res)
    }

    /// Operator-driven verified signed remote install into Catalog mode + `q.lock`.
    pub(super) fn execute_install_remote(
        &self,
        request_id: String,
        package_ref: String,
        expected_tree_sha256: Option<String>,
    ) -> Result<PackageCommandResult> {
        let candidate =
            self.fetch_and_verify_remote_candidate_unlocked(&package_ref, Some(false))?;
        if let Some(ref expected) = expected_tree_sha256 {
            ensure!(
                candidate.materialization.tree_fingerprint == expected.trim(),
                "expected_tree_sha256 mismatch (expected {}, got {})",
                expected.trim(),
                candidate.materialization.tree_fingerprint
            );
        }

        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            ensure_no_tap_shadowing(&candidate.parsed, &state.catalog, &state.taps, false)?;
            ensure!(
                state.catalog.packages.len() < MAX_PACKAGES,
                "package catalog is full"
            );
        }

        let mat = self.store.materialize(
            &candidate.parsed.installed_id,
            &candidate.revision,
            &candidate.snapshot,
        )?;
        ensure!(
            mat.tree_fingerprint == candidate.target.tree_sha256,
            "materialized tree_sha256 drifted from signed target digest"
        );
        let now = Utc::now();
        let record = record_from_remote_materialization(&candidate, mat, 0, now, now);
        self.publish_record(record.clone())?;
        self.gc_package_revisions_after_commit(&record.id, "install remote package");
        self.events.emit_detailed(
            PackageEventKind::Installed,
            &record.id,
            Some(record.revision.clone()),
            Some(RootBindingMode::Catalog),
            None,
            record.tap.clone(),
            Some(format!(
                "installed `{}` from signed tap",
                candidate.parsed.display_ref
            )),
        );

        let mut res = PackageCommandResult::base(
            request_id,
            true,
            "install_remote",
            format!(
                "installed `{}` from tap `{}`",
                record.id, candidate.parsed.tap
            ),
        );
        res.package = Some(record);
        res.pinning_notes = candidate.pinning_notes;
        Ok(res)
    }

    /// Signed remote upgrade: commits smoothly if non-expanding, or holds fail-closed on expansion.
    pub(super) fn execute_upgrade_remote(
        &self,
        request_id: String,
        package_ref: String,
    ) -> Result<PackageCommandResult> {
        let candidate =
            self.fetch_and_verify_remote_candidate_unlocked(&package_ref, Some(true))?;
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let existing = self
            .cached_catalog()
            .packages
            .get(&candidate.parsed.installed_id)
            .cloned()
            .with_context(|| {
                format!(
                    "package `{}` is not installed",
                    candidate.parsed.installed_id
                )
            })?;
        ensure!(
            existing.kind == PackageKind::Installed && existing.state == PackageState::Installed,
            "package `{}` cannot be upgraded",
            existing.id
        );
        if existing.revision == candidate.revision {
            let mut res =
                PackageCommandResult::base(request_id, true, "upgrade_remote", "already current");
            res.package = Some(existing);
            return Ok(res);
        }

        let now = Utc::now();
        let preview_record = record_from_remote_materialization(
            &candidate,
            candidate.materialization.clone(),
            existing.reference_count,
            existing.created_at,
            now,
        );
        let old_bill = existing.facets.capability_bill(&existing.risk_flags);
        let new_bill = preview_record
            .facets
            .capability_bill(&preview_record.risk_flags);
        let diff = compute_capability_diff(&old_bill, &new_bill);
        let old_manuals = self.read_package_manual_texts_locked(&existing)?;
        let manual_diffs = diff_manual_trees(&old_manuals, &candidate.manual_texts);

        if diff.expands_authority {
            return self.hold_expanding_upgrade_locked(
                request_id,
                preview_record,
                candidate.snapshot,
                diff,
                manual_diffs,
                candidate.pinning_notes,
                StagedRequester::Operator,
            );
        }

        let mat = self.store.materialize(
            &preview_record.id,
            &preview_record.revision,
            &candidate.snapshot,
        )?;
        ensure!(
            mat.tree_fingerprint == candidate.target.tree_sha256,
            "materialized tree_sha256 drifted from signed target digest"
        );
        let new_record = record_from_remote_materialization(
            &candidate,
            mat,
            existing.reference_count,
            existing.created_at,
            now,
        );
        self.publish_record(new_record.clone())?;
        self.clear_pending_upgrades_for_locked(&new_record.id)?;
        self.gc_package_revisions_after_commit(&new_record.id, "upgrade remote package");
        self.events.emit_detailed(
            PackageEventKind::Upgraded,
            &new_record.id,
            Some(new_record.revision.clone()),
            None,
            None,
            new_record.tap.clone(),
            Some("upgraded (non-expanding capabilities)".to_string()),
        );
        let mut res =
            PackageCommandResult::base(request_id, true, "upgrade_remote", "upgraded".to_string());
        res.package = Some(new_record);
        res.capability_diff = Some(diff);
        res.manual_diffs = manual_diffs;
        res.pinning_notes = candidate.pinning_notes;
        Ok(res)
    }

    #[allow(clippy::too_many_arguments, reason = "cohesive held-upgrade builder")]
    pub(super) fn hold_expanding_upgrade_locked(
        &self,
        request_id: String,
        candidate_record: PackageRecord,
        snapshot: PackageSnapshot,
        diff: CapabilityDiff,
        manual_diffs: Vec<ManualFileDiff>,
        pinning_notes: Vec<RunnerPinningNote>,
        requested_by: StagedRequester,
    ) -> Result<PackageCommandResult> {
        self.clear_pending_upgrades_for_locked(&candidate_record.id)?;
        let staged_id = format!("stg-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let manifest = candidate_record.manifest_doc();
        let capability_bill = manifest.capability_bill.clone();
        let review = StagedPackageReview {
            staged_id: staged_id.clone(),
            kind: StagedReviewKind::Upgrade,
            package_id: candidate_record.id.clone(),
            package_ref: candidate_record.package_ref.clone(),
            tap: candidate_record.tap.clone(),
            version: candidate_record.manifest_version.clone(),
            source_url: candidate_record.source_url.clone(),
            commit: candidate_record.commit.clone(),
            revision: candidate_record.revision.clone(),
            tree_sha256: candidate_record.materialized_fingerprint.clone(),
            signer_key_id: candidate_record.signer_key_id,
            attestation: candidate_record.attestation,
            requested_by,
            manifest,
            capability_bill,
            capability_diff: Some(diff.clone()),
            manual_diffs: manual_diffs.clone(),
            pinning_notes: pinning_notes.clone(),
            created_at: Utc::now(),
        };
        let reason_summary = diff.expansion_reasons.join("; ");
        self.insert_staged_entry_locked(StoredStagedEntry {
            review: review.clone(),
            snapshot,
        })?;
        self.events.emit_detailed(
            PackageEventKind::PermissionDiffRequired,
            &review.package_id,
            Some(review.revision.clone()),
            None,
            Some(staged_id),
            review.tap.clone(),
            Some(reason_summary.clone()),
        );
        let mut res = PackageCommandResult::base(
            request_id,
            true,
            "upgrade_held",
            format!("upgrade held pending permission diff review ({reason_summary})"),
        );
        res.staged_review = Some(review);
        res.capability_diff = Some(diff);
        res.manual_diffs = manual_diffs;
        res.pinning_notes = pinning_notes;
        Ok(res)
    }

    pub(super) fn approve_staged_locked(
        &self,
        request_id: String,
        staged_id: &str,
        expected_tree_sha256: Option<&str>,
    ) -> Result<PackageCommandResult> {
        let entry = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .staged
                .get(staged_id)
                .cloned()
                .with_context(|| format!("staged review `{staged_id}` not found"))?
        };
        if let Some(expected) = expected_tree_sha256 {
            ensure!(
                entry.review.tree_sha256 == expected.trim(),
                "expected_tree_sha256 mismatch for staged `{staged_id}` (TOCTOU protection)"
            );
        }
        let recomputed_rev = fingerprint(&entry.snapshot)?;
        ensure!(
            recomputed_rev == entry.review.revision,
            "staged snapshot revision drifted before approval"
        );

        let existing = self
            .cached_catalog()
            .packages
            .get(&entry.review.package_id)
            .cloned();
        let (reference_count, created_at, is_upgrade, prev_source_kind) = match entry.review.kind {
            StagedReviewKind::Install => {
                ensure!(
                    existing.is_none(),
                    "package `{}` is already installed",
                    entry.review.package_id
                );
                (0, Utc::now(), false, None)
            }
            StagedReviewKind::Upgrade => {
                let prev = existing.with_context(|| {
                    format!(
                        "package `{}` is no longer installed",
                        entry.review.package_id
                    )
                })?;
                ensure!(
                    prev.kind == PackageKind::Installed && prev.state == PackageState::Installed,
                    "package `{}` cannot be upgraded",
                    prev.id
                );
                (
                    prev.reference_count,
                    prev.created_at,
                    true,
                    Some(prev.source_kind),
                )
            }
        };

        let mat =
            self.store
                .materialize(&entry.review.package_id, &recomputed_rev, &entry.snapshot)?;
        ensure!(
            mat.tree_fingerprint == entry.review.tree_sha256,
            "materialized tree_sha256 mismatch for staged `{staged_id}`"
        );
        let now = Utc::now();
        let mut record = record_from_materialization(
            entry.review.package_id.clone(),
            recomputed_rev,
            PackageKind::Installed,
            reference_count,
            created_at,
            now,
            mat,
        );
        if entry.review.tap.is_some() {
            record.source_kind = "tap".to_string();
        } else if prev_source_kind.as_deref() == Some("mcp_json")
            || entry.snapshot.source_name == "mcp.json"
        {
            record.source_kind = "mcp_json".to_string();
        }
        record.tap = entry.review.tap.clone();
        record.package_ref = entry.review.package_ref.clone();
        record.source_url = entry.review.source_url.clone();
        record.commit = entry.review.commit.clone();
        record.signer_key_id = entry.review.signer_key_id.clone();
        record.attestation = entry.review.attestation.clone();
        record.locked_at = Some(now);

        self.publish_record(record.clone())?;
        self.remove_staged_entry_locked(staged_id)?;
        self.gc_package_revisions_after_commit(&record.id, "approve staged package");
        self.events.emit_detailed(
            if is_upgrade {
                PackageEventKind::Upgraded
            } else {
                PackageEventKind::Installed
            },
            &record.id,
            Some(record.revision.clone()),
            (!is_upgrade).then_some(RootBindingMode::Catalog),
            Some(staged_id.to_string()),
            record.tap.clone(),
            Some(if is_upgrade {
                "approved held upgrade".to_string()
            } else {
                "approved staged install".to_string()
            }),
        );

        let mut res = PackageCommandResult::base(
            request_id,
            true,
            if is_upgrade {
                "approve_upgrade"
            } else {
                "approve_staged"
            },
            if is_upgrade {
                format!("approved upgrade for `{}`", record.id)
            } else {
                format!("approved staged install `{}`", record.id)
            },
        );
        res.package = Some(record);
        res.capability_diff = entry.review.capability_diff;
        res.manual_diffs = entry.review.manual_diffs;
        Ok(res)
    }

    pub(super) fn reject_staged_locked(
        &self,
        request_id: String,
        staged_id: &str,
    ) -> Result<PackageCommandResult> {
        let removed = self.remove_staged_entry_locked(staged_id)?;
        self.events.emit_detailed(
            PackageEventKind::StagedRejected,
            &removed.review.package_id,
            Some(removed.review.revision.clone()),
            None,
            Some(staged_id.to_string()),
            removed.review.tap.clone(),
            Some("rejected staged review".to_string()),
        );
        Ok(PackageCommandResult::base(
            request_id,
            true,
            "reject_staged",
            format!("rejected staged review `{staged_id}`"),
        ))
    }

    fn insert_staged_entry_locked(&self, entry: StoredStagedEntry) -> Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.staged.insert(entry.review.staged_id.clone(), entry);
        if let Some(root) = self.store.disk_root() {
            persist_staged_store(root, &state.staged)?;
        }
        Ok(())
    }

    fn remove_staged_entry_locked(&self, staged_id: &str) -> Result<StoredStagedEntry> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let removed = state
            .staged
            .remove(staged_id)
            .with_context(|| format!("staged review `{staged_id}` not found"))?;
        if let Some(root) = self.store.disk_root() {
            persist_staged_store(root, &state.staged)?;
        }
        Ok(removed)
    }

    pub(super) fn clear_pending_upgrades_for_locked(&self, package_id: &str) -> Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let before = state.staged.len();
        state.staged.retain(|_, entry| {
            !(entry.review.kind == StagedReviewKind::Upgrade
                && entry.review.package_id == package_id)
        });
        if state.staged.len() != before
            && let Some(root) = self.store.disk_root()
        {
            persist_staged_store(root, &state.staged)?;
        }
        Ok(())
    }
}

pub(super) fn ensure_tap_fresh(tap: &StoredTapRecord, now: chrono::DateTime<Utc>) -> Result<()> {
    let expires_at = tap.expires_at.with_context(|| {
        format!(
            "tap `{}` metadata has no expiry timestamp; run `alan q tap sync {}` first",
            tap.alias, tap.alias
        )
    })?;
    ensure!(
        expires_at > now,
        "tap `{}` metadata expired at {}; run `alan q tap sync {}` to refresh signed metadata",
        tap.alias,
        expires_at.to_rfc3339(),
        tap.alias
    );
    Ok(())
}

fn ensure_no_tap_shadowing(
    parsed: &ParsedPackageRef,
    catalog: &PackageCatalog,
    taps: &BTreeMap<String, StoredTapRecord>,
    is_upgrade: bool,
) -> Result<()> {
    if !parsed.official {
        if let Some(existing) = catalog.packages.get(&parsed.installed_id) {
            ensure!(
                existing.kind != PackageKind::Preinstalled,
                "third-party package `{}` cannot shadow preinstalled package `{}`",
                parsed.display_ref,
                parsed.installed_id
            );
            ensure!(
                existing.package_ref.as_deref() == Some(parsed.display_ref.as_str()),
                "third-party package `{}` collides with existing package `{}` (anti-typosquatting)",
                parsed.display_ref,
                parsed.installed_id
            );
        }
        if let Some(official_tap) = taps.get(OFFICIAL_TAP_ALIAS)
            && let Some(official_targets) = official_tap.targets.as_ref()
            && official_targets.packages.contains_key(&parsed.installed_id)
        {
            bail!(
                "third-party package `{}` cannot shadow official package `{}` in `{OFFICIAL_TAP_ALIAS}`",
                parsed.display_ref,
                parsed.installed_id
            );
        }
    }

    if is_upgrade {
        let existing = catalog
            .packages
            .get(&parsed.installed_id)
            .with_context(|| format!("package `{}` is not installed", parsed.installed_id))?;
        ensure!(
            existing.kind == PackageKind::Installed,
            "preinstalled package `{}` cannot be upgraded by an operator",
            parsed.installed_id
        );
        if let Some(existing_tap) = existing.tap.as_deref() {
            ensure!(
                existing_tap == parsed.tap,
                "package `{}` belongs to tap `{existing_tap}`, cannot upgrade from `{}`",
                parsed.installed_id,
                parsed.tap
            );
        }
        if let Some(existing_ref) = existing.package_ref.as_deref() {
            ensure!(
                existing_ref == parsed.display_ref,
                "package `{}` belongs to `{existing_ref}`, cannot upgrade from `{}`",
                parsed.installed_id,
                parsed.display_ref
            );
        }
    } else if catalog.packages.contains_key(&parsed.installed_id) {
        bail!(
            "package `{}` is already installed; use upgrade instead",
            parsed.installed_id
        );
    }
    Ok(())
}

fn record_from_remote_materialization(
    candidate: &VerifiedRemoteCandidate,
    materialization: MaterializationManifest,
    reference_count: u64,
    created_at: chrono::DateTime<Utc>,
    updated_at: chrono::DateTime<Utc>,
) -> PackageRecord {
    let mut record = record_from_materialization(
        candidate.parsed.installed_id.clone(),
        candidate.revision.clone(),
        PackageKind::Installed,
        reference_count,
        created_at,
        updated_at,
        materialization,
    );
    record.source_kind = "tap".to_string();
    record.tap = Some(candidate.parsed.tap.clone());
    record.package_ref = Some(candidate.parsed.display_ref.clone());
    record.source_url = Some(candidate.target.artifact_url.clone());
    record.commit = Some(candidate.target.commit.clone());
    record.signer_key_id = Some(candidate.signer_key_id.clone());
    record.attestation = candidate.attestation.clone();
    record.locked_at = Some(updated_at);
    record
}

pub(super) fn extract_manual_texts_from_content(
    facets: &super::types::PackageFacets,
    content_files: &BTreeMap<String, Vec<u8>>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for manual in &facets.manuals {
        let prefix = format!("{}/", manual.root.trim_matches('/'));
        for (path, bytes) in content_files {
            if let Some(rel) = path.strip_prefix(&prefix)
                && let Ok(text) = std::str::from_utf8(bytes)
            {
                out.insert(format!("{}/{rel}", manual.skill_id), text.to_string());
            }
        }
    }
    out
}
