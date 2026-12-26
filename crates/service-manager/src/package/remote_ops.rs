//! Phase 2 signed remote Tap operations, TOFU fingerprint approval, and Discover search
//! (ADR-0074).
//!
//! All [`RemoteFetcher`] network calls run OUTSIDE `PackageService` locks so slow or
//! failing network I/O never blocks `/mnt/package` reads, `/events`, or local operations.

use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;

use super::events::PackageEventKind;
use super::remote::{
    RemoteFetchLimits, RemoteFetcher, StoredTapRecord, TapIndexDoc, TapMetaDoc, TapSearchHit,
    TapStatusDoc, join_tap_url, origin_of_url, persist_taps_store, validate_tap_alias,
};
use super::tuf::{
    MAX_ROOT_CHAIN_STEPS, OFFICIAL_TAP_ALIAS, VerifiedTapBundle, peek_root_version,
    root_fingerprint, validate_remote_url, verify_root_self_signed, verify_tap_bundle,
};
use super::{PackageCommandResult, PackageService};

pub(super) struct RawFetchedTap {
    pub(super) root_json: Vec<u8>,
    pub(super) root_chain: Vec<Vec<u8>>,
    pub(super) timestamp_json: Vec<u8>,
    pub(super) snapshot_json: Vec<u8>,
    pub(super) targets_json: Vec<u8>,
}

impl PackageService {
    /// Installs or replaces the isolated network-only [`RemoteFetcher`] adapter.
    pub fn set_remote_fetcher(&self, fetcher: Arc<dyn RemoteFetcher>) {
        *self
            .remote_fetcher
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(fetcher);
    }

    /// Builder-style helper attaching an isolated [`RemoteFetcher`] to this [`PackageService`].
    pub fn with_remote_fetcher(self: Arc<Self>, fetcher: Arc<dyn RemoteFetcher>) -> Arc<Self> {
        self.set_remote_fetcher(fetcher);
        self
    }

    /// Overrides the bundled `alan-official` Tap URL and pinned root metadata (for hermetic tests).
    pub fn with_official_tap_override(
        &self,
        url: impl Into<String>,
        root_json: Vec<u8>,
    ) -> Result<()> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let record = StoredTapRecord::from_official_root(url.into(), root_json)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.taps.insert(OFFICIAL_TAP_ALIAS.to_string(), record);
        if let Some(root) = self.store.disk_root() {
            persist_taps_store(root, &state.taps)?;
        }
        Ok(())
    }

    /// Lists metadata for all registered Taps (`alan-official` + third-party Taps).
    pub fn list_taps(&self) -> Result<Vec<TapMetaDoc>> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(state.taps.values().map(StoredTapRecord::meta_doc).collect())
    }

    /// Returns `/mnt/package/taps/<alias>/meta.json`.
    pub fn tap_meta(&self, alias: &str) -> Result<TapMetaDoc> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .taps
            .get(alias)
            .map(StoredTapRecord::meta_doc)
            .with_context(|| format!("tap `{alias}` is not registered"))
    }

    /// Returns `/mnt/package/taps/<alias>/index.json` (empty while pending TOFU).
    pub fn tap_index(&self, alias: &str) -> Result<TapIndexDoc> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .taps
            .get(alias)
            .map(StoredTapRecord::index_doc)
            .with_context(|| format!("tap `{alias}` is not registered"))
    }

    /// Returns `/mnt/package/taps/<alias>/status`.
    pub fn tap_status(&self, alias: &str) -> Result<TapStatusDoc> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .taps
            .get(alias)
            .map(StoredTapRecord::status_doc)
            .with_context(|| format!("tap `{alias}` is not registered"))
    }

    /// Searches verified targets across all trusted Taps (or one specific Tap).
    pub fn search_taps(&self, query: &str, tap_filter: Option<&str>) -> Result<Vec<TapSearchHit>> {
        let needle = query.trim().to_ascii_lowercase();
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut hits = Vec::new();
        for tap in state.taps.values() {
            if !tap.trusted {
                continue;
            }
            if let Some(filter) = tap_filter
                && tap.alias != filter
            {
                continue;
            }
            let Some(targets) = tap.targets.as_ref() else {
                continue;
            };
            for entry in targets.packages.values() {
                let package_ref = if tap.official {
                    entry.id.clone()
                } else {
                    format!("{}/{}", tap.alias, entry.id)
                };
                let installed_id = if tap.official {
                    entry.id.clone()
                } else {
                    format!("{}-{}", tap.alias, entry.id)
                };
                let matched = needle.is_empty()
                    || entry.id.to_ascii_lowercase().contains(&needle)
                    || package_ref.to_ascii_lowercase().contains(&needle)
                    || entry
                        .description
                        .as_deref()
                        .is_some_and(|d| d.to_ascii_lowercase().contains(&needle))
                    || entry
                        .facets
                        .iter()
                        .any(|f| f.to_ascii_lowercase().contains(&needle))
                    || entry
                        .network_domains
                        .iter()
                        .any(|d| d.to_ascii_lowercase().contains(&needle));
                if matched {
                    hits.push(TapSearchHit {
                        tap: tap.alias.clone(),
                        official: tap.official,
                        id: entry.id.clone(),
                        package_ref,
                        installed_id: installed_id.clone(),
                        version: entry.version.clone(),
                        description: entry.description.clone(),
                        facets: entry.facets.clone(),
                        network_domains: entry.network_domains.clone(),
                        tree_sha256: entry.tree_sha256.clone(),
                        attestation: entry.attestation.clone(),
                        installed: state.catalog.packages.contains_key(&installed_id),
                    });
                }
            }
        }
        hits.sort_by(|a, b| a.package_ref.cmp(&b.package_ref));
        Ok(hits)
    }

    pub(super) fn tap_names_snapshot(&self) -> Vec<String> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.refresh();
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.taps.keys().cloned().collect()
    }

    pub(super) fn require_remote_fetcher(&self) -> Result<Arc<dyn RemoteFetcher>> {
        self.remote_fetcher
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .context(
                "remote package fetching is unavailable (no isolated RemoteFetcher configured)",
            )
    }

    fn fetch_tap_raw_unlocked(
        &self,
        tap_url: &str,
        current_root_version: Option<u64>,
    ) -> Result<RawFetchedTap> {
        validate_remote_url(tap_url, "tap")?;
        let fetcher = self.require_remote_fetcher()?;
        let origin = origin_of_url(tap_url)?;
        let limits = RemoteFetchLimits::metadata();

        let root_json =
            fetcher.fetch_bytes(&join_tap_url(tap_url, "root.json"), &origin, &limits)?;
        let mut root_chain = Vec::new();
        if let Some(prev_v) = current_root_version {
            let remote_v = peek_root_version(&root_json)?;
            ensure!(
                remote_v >= prev_v,
                "root metadata rollback detected (v{remote_v} < v{prev_v})"
            );
            ensure!(
                remote_v.saturating_sub(prev_v) <= MAX_ROOT_CHAIN_STEPS as u64,
                "root rotation chain exceeds maximum length ({MAX_ROOT_CHAIN_STEPS})"
            );
            for next_v in (prev_v + 1)..=remote_v {
                let step = fetcher.fetch_bytes(
                    &join_tap_url(tap_url, &format!("{next_v}.root.json")),
                    &origin,
                    &limits,
                )?;
                root_chain.push(step);
            }
        }

        let timestamp_json =
            fetcher.fetch_bytes(&join_tap_url(tap_url, "timestamp.json"), &origin, &limits)?;
        let snapshot_json =
            fetcher.fetch_bytes(&join_tap_url(tap_url, "snapshot.json"), &origin, &limits)?;
        let targets_json =
            fetcher.fetch_bytes(&join_tap_url(tap_url, "targets.json"), &origin, &limits)?;

        Ok(RawFetchedTap {
            root_json,
            root_chain,
            timestamp_json,
            snapshot_json,
            targets_json,
        })
    }

    /// Registers a third-party signed Git-backed Tap (holding untrusted until TOFU approval).
    pub(super) fn execute_tap_add(
        &self,
        request_id: String,
        alias: String,
        url: String,
        confirm_fingerprint: Option<String>,
    ) -> Result<PackageCommandResult> {
        validate_tap_alias(&alias)?;
        ensure!(
            alias != OFFICIAL_TAP_ALIAS,
            "cannot add or replace reserved official tap `{OFFICIAL_TAP_ALIAS}`"
        );
        validate_remote_url(&url, "tap")?;
        {
            let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
            let _tx = self.refresh()?;
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = state.taps.get(&alias)
                && existing.trusted
            {
                bail!("tap `{alias}` is already registered; remove it first to replace");
            }
        }

        let fetched = self.fetch_tap_raw_unlocked(&url, None)?;
        let now = Utc::now();
        let _self_root = verify_root_self_signed(&fetched.root_json, now)?;
        let verified = verify_tap_bundle(
            &fetched.root_json,
            &[],
            &fetched.timestamp_json,
            &fetched.snapshot_json,
            &fetched.targets_json,
            None,
            now,
        )?;
        let fp = root_fingerprint(&verified.root);

        let trusted = match confirm_fingerprint.as_deref() {
            Some(expected) => {
                ensure!(
                    expected.trim().eq_ignore_ascii_case(&fp),
                    "TOFU fingerprint mismatch for tap `{alias}` (expected {}, got {fp})",
                    expected.trim()
                );
                true
            }
            None => false,
        };

        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let mut record = StoredTapRecord::from_root_meta(
            alias.clone(),
            url,
            false,
            trusted,
            verified.root_json.clone(),
            &verified.root,
        );
        apply_verified_bundle(&mut record, &verified, now);
        if !trusted {
            record.last_synced_at = None;
        }
        let meta = record.meta_doc();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = state.taps.get(&alias)
                && existing.trusted
            {
                bail!("tap `{alias}` is already registered; remove it first to replace");
            }
            state.taps.insert(alias.clone(), record);
            if let Some(root) = self.store.disk_root() {
                persist_taps_store(root, &state.taps)?;
            }
        }

        if trusted {
            self.events.emit_detailed(
                PackageEventKind::TapSynced,
                &alias,
                None,
                None,
                None,
                Some(alias.clone()),
                Some(format!("trusted tap `{alias}` ({fp})")),
            );
            let mut res = PackageCommandResult::base(
                request_id,
                true,
                "tap_add",
                format!("added trusted tap `{alias}` ({fp})"),
            );
            res.tap_meta = Some(meta);
            Ok(res)
        } else {
            self.events.emit_detailed(
                PackageEventKind::TapTofuRequired,
                &alias,
                None,
                None,
                None,
                Some(alias.clone()),
                Some(format!("TOFU fingerprint confirmation required: {fp}")),
            );
            let mut res = PackageCommandResult::base(
                request_id,
                true,
                "tap_tofu_required",
                format!(
                    "tap `{alias}` awaits TOFU confirmation for root fingerprint {fp} (packages require `{alias}/<pkg>` qualification)"
                ),
            );
            res.tap_meta = Some(meta);
            Ok(res)
        }
    }

    pub(super) fn execute_approve_tap_tofu(
        &self,
        request_id: String,
        alias: String,
        expected_fingerprint: String,
    ) -> Result<PackageCommandResult> {
        validate_tap_alias(&alias)?;
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let meta = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let record = state
                .taps
                .get_mut(&alias)
                .with_context(|| format!("tap `{alias}` is not registered"))?;
            ensure!(
                !record.official && !record.trusted,
                "tap `{alias}` is not awaiting TOFU confirmation"
            );
            ensure!(
                expected_fingerprint
                    .trim()
                    .eq_ignore_ascii_case(&record.root_fingerprint),
                "TOFU fingerprint mismatch for tap `{alias}` (expected {}, actual {})",
                expected_fingerprint.trim(),
                record.root_fingerprint
            );
            record.trusted = true;
            record.last_synced_at = Some(Utc::now());
            record.last_error = None;
            let meta = record.meta_doc();
            if let Some(root) = self.store.disk_root() {
                persist_taps_store(root, &state.taps)?;
            }
            meta
        };
        self.events.emit_detailed(
            PackageEventKind::TapSynced,
            &alias,
            None,
            None,
            None,
            Some(alias.clone()),
            Some(format!("TOFU approved ({})", meta.root_fingerprint)),
        );
        let mut res = PackageCommandResult::base(
            request_id,
            true,
            "approve_tap_tofu",
            format!("trusted tap `{alias}` ({})", meta.root_fingerprint),
        );
        res.tap_meta = Some(meta);
        Ok(res)
    }

    pub(super) fn execute_tap_sync(
        &self,
        request_id: String,
        alias: Option<String>,
    ) -> Result<PackageCommandResult> {
        let targets_to_sync: Vec<StoredTapRecord> = {
            let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
            let _tx = self.refresh()?;
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref a) = alias {
                validate_tap_alias(a)?;
                let rec = state
                    .taps
                    .get(a)
                    .with_context(|| format!("tap `{a}` is not registered"))?
                    .clone();
                ensure!(
                    rec.trusted,
                    "tap `{a}` has not been TOFU-approved yet; run approve_tap_tofu first"
                );
                vec![rec]
            } else {
                state.taps.values().filter(|t| t.trusted).cloned().collect()
            }
        };

        let now = Utc::now();
        let mut verified_updates = Vec::with_capacity(targets_to_sync.len());
        for rec in &targets_to_sync {
            let fetched = self.fetch_tap_raw_unlocked(&rec.url, Some(rec.root_version))?;
            let prev = rec.previous_versions();
            let verified = verify_tap_bundle(
                &rec.root_json,
                &fetched.root_chain,
                &fetched.timestamp_json,
                &fetched.snapshot_json,
                &fetched.targets_json,
                prev.as_ref(),
                now,
            )
            .with_context(|| format!("verify signed TUF metadata for tap `{}`", rec.alias))?;
            verified_updates.push((rec.alias.clone(), rec.url.clone(), verified));
        }

        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        let mut last_meta = None;
        let mut applied_events = Vec::with_capacity(verified_updates.len());
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            for (tap_alias, synced_url, verified) in &verified_updates {
                let Some(rec) = state.taps.get_mut(tap_alias) else {
                    if alias.is_some() {
                        bail!("tap `{tap_alias}` was removed before sync could commit");
                    }
                    continue;
                };
                if !rec.trusted || rec.url != *synced_url {
                    if alias.is_some() {
                        bail!("tap `{tap_alias}` changed concurrently before sync could commit");
                    }
                    continue;
                }
                let is_monotonic = verified.root.version >= rec.root_version
                    && verified.timestamp.version >= rec.timestamp_version
                    && verified.snapshot.version >= rec.snapshot_version
                    && verified.targets.version >= rec.targets_version;
                if is_monotonic {
                    apply_verified_bundle(rec, verified, now);
                }
                last_meta = Some(rec.meta_doc());
                applied_events.push((tap_alias.clone(), rec.targets_version));
            }
            if let Some(root) = self.store.disk_root() {
                persist_taps_store(root, &state.taps)?;
            }
        }
        for (tap_alias, targets_version) in &applied_events {
            self.events.emit_detailed(
                PackageEventKind::TapSynced,
                tap_alias,
                None,
                None,
                None,
                Some(tap_alias.clone()),
                Some(format!("synced targets v{targets_version}")),
            );
        }

        let mut res = PackageCommandResult::base(
            request_id,
            true,
            "tap_sync",
            format!("synced {} tap(s)", applied_events.len()),
        );
        if applied_events.len() == 1 {
            res.tap_meta = last_meta;
        }
        Ok(res)
    }

    pub(super) fn execute_tap_remove(
        &self,
        request_id: String,
        alias: String,
    ) -> Result<PackageCommandResult> {
        validate_tap_alias(&alias)?;
        ensure!(
            alias != OFFICIAL_TAP_ALIAS,
            "official tap `{OFFICIAL_TAP_ALIAS}` cannot be removed"
        );
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _tx = self.refresh()?;
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(
                state.taps.remove(&alias).is_some(),
                "tap `{alias}` is not registered"
            );
            if let Some(root) = self.store.disk_root() {
                persist_taps_store(root, &state.taps)?;
            }
        }
        self.events.emit_detailed(
            PackageEventKind::TapRemoved,
            &alias,
            None,
            None,
            None,
            Some(alias.clone()),
            Some(format!("removed tap `{alias}`")),
        );
        Ok(PackageCommandResult::base(
            request_id,
            true,
            "tap_remove",
            format!("removed tap `{alias}`"),
        ))
    }

    pub(super) fn execute_search(
        &self,
        request_id: String,
        query: String,
        tap: Option<String>,
    ) -> Result<PackageCommandResult> {
        if let Some(ref alias) = tap {
            validate_tap_alias(alias)?;
        }
        let hits = self.search_taps(&query, tap.as_deref())?;
        let mut res = PackageCommandResult::base(
            request_id,
            true,
            "search",
            format!("found {} package(s)", hits.len()),
        );
        res.search_results = hits;
        Ok(res)
    }
}

fn apply_verified_bundle(
    record: &mut StoredTapRecord,
    verified: &VerifiedTapBundle,
    now: chrono::DateTime<Utc>,
) {
    record.root_json = verified.root_json.clone();
    record.root_fingerprint = root_fingerprint(&verified.root);
    record.root_key_ids = verified.root.roles.root.keyids.clone();
    record.root_version = verified.root.version;
    record.timestamp_version = verified.timestamp.version;
    record.snapshot_version = verified.snapshot.version;
    record.targets_version = verified.targets.version;
    record.snapshot_sha256 = Some(verified.snapshot_sha256.clone());
    record.targets_signer_key_id = Some(verified.targets_signer_key_id.clone());
    record.expires_at = Some(
        verified
            .root
            .expires
            .min(verified.timestamp.expires)
            .min(verified.snapshot.expires)
            .min(verified.targets.expires),
    );
    record.last_synced_at = Some(now);
    record.targets = Some(verified.targets.clone());
    record.last_error = None;
}
