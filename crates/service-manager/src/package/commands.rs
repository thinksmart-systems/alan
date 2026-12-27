//! Package Service command dispatch, staging, `mcp.json` import, Phase 2 remote/review ops,
//! and request validation.

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};

use super::lockfile::{load_lockfile, verify_lockfile_matches_catalog};
use super::materializer::{fingerprint, materialize_in_memory, validate_snapshot};
use super::remote::{StagedReviewKind, parse_package_ref, validate_tap_alias};
use super::risk::analyze_runner_pinning;
use super::sync::record_from_materialization;
use super::tuf::validate_remote_url;
use super::{
    FileserverGrantDir, FileserverMountAccess, MAX_RESULTS, PackageCommand, PackageCommandResult,
    PackageItemCommand, PackageKind, PackageService, PackageSnapshot, PackageSyncEntry,
    RootActivationOptions, RootBindingMode, snapshots_from_mcp_json_with_pins, validate_package_id,
};

/// RAII guard that atomically reserves a `request_id` in `in_flight_requests` before command
/// dispatch and transitions it into `results` in a single `state` lock acquisition on completion.
///
/// If execution unwinds unexpectedly (panic) before `complete`, `Drop` removes the in-flight
/// reservation so the table cannot leak or wedge.
struct RequestReservation<'a> {
    service: &'a PackageService,
    request_id: String,
    finished: bool,
}

impl<'a> RequestReservation<'a> {
    fn acquire(service: &'a PackageService, request_id: String) -> Result<Self> {
        let mut state = service.state.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(
            !state.results.contains_key(&request_id)
                && !state.in_flight_requests.contains(&request_id),
            "duplicate package request id"
        );
        state.in_flight_requests.insert(request_id.clone());
        Ok(Self {
            service,
            request_id,
            finished: false,
        })
    }

    fn complete(mut self, result: PackageCommandResult) {
        let mut state = self.service.state.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight_requests.remove(&self.request_id);
        state.status = format!("{}:{}", result.action, result.message);
        if !state.results.contains_key(&self.request_id) {
            state.result_order.push(self.request_id.clone());
        }
        state.results.insert(self.request_id.clone(), result);
        while state.result_order.len() > MAX_RESULTS {
            let oldest = state.result_order.remove(0);
            state.results.remove(&oldest);
        }
        self.finished = true;
    }
}

impl Drop for RequestReservation<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let mut state = self.service.state.lock().unwrap_or_else(|e| e.into_inner());
            state.in_flight_requests.remove(&self.request_id);
        }
    }
}

impl PackageService {
    /// Executes a validated global Quartermaster command.
    ///
    /// Remote-fetching commands (`tap_add`, `tap_sync`, `stage_remote`, `install_remote`,
    /// `upgrade_remote`, `sync_locked`) perform [`crate::RemoteFetcher`] network I/O OUTSIDE
    /// `PackageService` locks so slow fetches never block `/mnt/package` reads or events.
    pub fn execute(&self, command: PackageCommand) -> Result<PackageCommandResult> {
        validate_command(&command)?;
        let request_id = command.request_id().to_string();
        let reservation = RequestReservation::acquire(self, request_id.clone())?;
        let action = command.action().to_string();

        let attempted = match command {
            // Remote / Tap operations manage their own lock scopes around network I/O.
            PackageCommand::TapAdd {
                request_id,
                alias,
                url,
                confirm_fingerprint,
            } => self.execute_tap_add(request_id, alias, url, confirm_fingerprint),
            PackageCommand::ApproveTapTofu {
                request_id,
                alias,
                expected_fingerprint,
            } => self.execute_approve_tap_tofu(request_id, alias, expected_fingerprint),
            PackageCommand::TapSync { request_id, alias } => {
                self.execute_tap_sync(request_id, alias)
            }
            PackageCommand::TapRemove { request_id, alias } => {
                self.execute_tap_remove(request_id, alias)
            }
            PackageCommand::Search {
                request_id,
                query,
                tap,
            } => self.execute_search(request_id, query, tap),
            PackageCommand::StageRemote {
                request_id,
                package_ref,
                requested_by,
            } => self.execute_stage_remote(request_id, package_ref, requested_by),
            PackageCommand::InstallRemote {
                request_id,
                package_ref,
                expected_tree_sha256,
            } => self.execute_install_remote(request_id, package_ref, expected_tree_sha256),
            PackageCommand::UpgradeRemote {
                request_id,
                package_ref,
            } => self.execute_upgrade_remote(request_id, package_ref),
            PackageCommand::SyncLocked {
                request_id,
                lock_doc,
            } => self.execute_sync_locked(request_id, lock_doc),

            // Local operations execute synchronously inside the operation lock.
            local_command => {
                let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
                self.refresh().and_then(|_transaction| match local_command {
                    PackageCommand::Install {
                        request_id,
                        package_id,
                        snapshot,
                    } => self.install(request_id, package_id, snapshot),
                    PackageCommand::Stage {
                        request_id,
                        package_id,
                        snapshot,
                    } => self.stage_preview(request_id, package_id, snapshot),
                    PackageCommand::ImportMcpJson {
                        request_id,
                        raw_json,
                        allow_network,
                        package_id,
                        pin_versions,
                    } => self.import_mcp_json(
                        request_id,
                        &raw_json,
                        allow_network,
                        package_id.as_deref(),
                        &pin_versions,
                    ),
                    PackageCommand::StageMcpJson {
                        request_id,
                        raw_json,
                        allow_network,
                        package_id,
                        pin_versions,
                    } => self.stage_mcp_json(
                        request_id,
                        &raw_json,
                        allow_network,
                        package_id.as_deref(),
                        &pin_versions,
                    ),
                    PackageCommand::List { request_id } => {
                        let mut res =
                            PackageCommandResult::base(request_id, true, "list", "package catalog");
                        res.catalog = Some(self.cached_catalog());
                        Ok(res)
                    }
                    PackageCommand::Upgrade {
                        request_id,
                        package_id,
                        snapshot,
                    } => self.upgrade(request_id, package_id, snapshot),
                    PackageCommand::Uninstall {
                        request_id,
                        package_id,
                    } => self.remove_package(request_id, package_id, PackageKind::Installed),
                    PackageCommand::Sync {
                        request_id,
                        packages,
                        prune,
                    } => self.sync(request_id, packages, prune),
                    PackageCommand::Verify { request_id } => self.verify_catalog(request_id),
                    PackageCommand::Bind {
                        request_id,
                        package_id,
                        mode,
                        access,
                        allow_network,
                        host_grant_ids,
                        allowed_mounts,
                        grant_dirs,
                        allow_local_unix_sockets,
                    } => {
                        let activation = self.resolve_binding_activation_locked(
                            &package_id,
                            mode,
                            access,
                            allow_network,
                            host_grant_ids,
                            allowed_mounts,
                            grant_dirs,
                            allow_local_unix_sockets,
                        )?;
                        let binding = self.bind_for_root_locked(&package_id, mode, activation)?;
                        let mut res = PackageCommandResult::base(
                            request_id,
                            true,
                            "bind",
                            format!("bound `{package_id}` ({})", binding.mode.as_str()),
                        );
                        res.package = self.cached_catalog().packages.get(&package_id).cloned();
                        res.binding = Some(binding);
                        Ok(res)
                    }
                    PackageCommand::ApproveStaged {
                        request_id,
                        staged_id,
                        expected_tree_sha256,
                    } => self.approve_staged_locked(
                        request_id,
                        &staged_id,
                        expected_tree_sha256.as_deref(),
                    ),
                    PackageCommand::RejectStaged {
                        request_id,
                        staged_id,
                    } => self.reject_staged_locked(request_id, &staged_id),
                    PackageCommand::TapAdd { .. }
                    | PackageCommand::ApproveTapTofu { .. }
                    | PackageCommand::TapSync { .. }
                    | PackageCommand::TapRemove { .. }
                    | PackageCommand::Search { .. }
                    | PackageCommand::StageRemote { .. }
                    | PackageCommand::InstallRemote { .. }
                    | PackageCommand::UpgradeRemote { .. }
                    | PackageCommand::SyncLocked { .. } => unreachable!(),
                })
            }
        };

        let result = attempted.unwrap_or_else(|error| {
            PackageCommandResult::base(
                request_id.clone(),
                false,
                action,
                bounded_error_message(&error),
            )
        });
        reservation.complete(result.clone());
        Ok(result)
    }

    /// Executes a per-package command written to `/mnt/package/installed/<pkg>/ctl`.
    ///
    /// Fails atomically (`Err`) on any validation or operational error; when `request_id` is
    /// provided, records the outcome in `/mnt/package/result` as well.
    pub fn execute_item_command(
        &self,
        package_id: &str,
        command: PackageItemCommand,
    ) -> Result<PackageCommandResult> {
        validate_package_id(package_id)?;
        let (explicit_req_id, action) = match &command {
            PackageItemCommand::Enable { request_id, .. } => (request_id.clone(), "enable"),
            PackageItemCommand::Disable { request_id, .. } => (request_id.clone(), "disable"),
            PackageItemCommand::SetBinding { request_id, .. } => {
                (request_id.clone(), "set_binding")
            }
            PackageItemCommand::Upgrade {
                request_id,
                snapshot,
            } => {
                validate_snapshot(snapshot)?;
                (request_id.clone(), "upgrade")
            }
            PackageItemCommand::Uninstall { request_id } => (request_id.clone(), "uninstall"),
            PackageItemCommand::ApproveUpgrade { request_id, .. } => {
                (request_id.clone(), "approve_upgrade")
            }
            PackageItemCommand::RejectUpgrade { request_id, .. } => {
                (request_id.clone(), "reject_upgrade")
            }
        };
        let reservation = if let Some(req_id) = explicit_req_id.as_deref() {
            validate_request_id(req_id)?;
            Some(RequestReservation::acquire(self, req_id.to_string())?)
        } else {
            None
        };
        let request_id = explicit_req_id
            .unwrap_or_else(|| format!("pkg-{action}-{}", uuid::Uuid::new_v4().simple()));
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());

        let outcome = self.refresh().and_then(|_tx| match command {
            PackageItemCommand::Enable {
                mode,
                access,
                allow_network,
                host_grant_ids,
                allowed_mounts,
                grant_dirs,
                allow_local_unix_sockets,
                ..
            } => {
                ensure!(
                    mode != RootBindingMode::Catalog,
                    "enable requires mode `manuals` or `active`"
                );
                let activation = self.resolve_binding_activation_locked(
                    package_id,
                    mode,
                    access,
                    allow_network,
                    host_grant_ids,
                    allowed_mounts,
                    grant_dirs,
                    allow_local_unix_sockets,
                )?;
                let binding = self.bind_for_root_locked(package_id, mode, activation)?;
                let mut res = PackageCommandResult::base(
                    request_id.clone(),
                    true,
                    action,
                    format!("enabled `{package_id}` ({})", binding.mode.as_str()),
                );
                res.package = self.cached_catalog().packages.get(package_id).cloned();
                res.binding = Some(binding);
                Ok(res)
            }
            PackageItemCommand::Disable { keep_manuals, .. } => {
                let target = if keep_manuals {
                    RootBindingMode::Manuals
                } else {
                    RootBindingMode::Catalog
                };
                let binding = self.bind_for_root_locked(package_id, target, None)?;
                let mut res = PackageCommandResult::base(
                    request_id.clone(),
                    true,
                    action,
                    format!("disabled `{package_id}` -> {}", target.as_str()),
                );
                res.package = self.cached_catalog().packages.get(package_id).cloned();
                res.binding = Some(binding);
                Ok(res)
            }
            PackageItemCommand::SetBinding {
                mode,
                access,
                allow_network,
                host_grant_ids,
                allowed_mounts,
                grant_dirs,
                allow_local_unix_sockets,
                ..
            } => {
                let activation = self.resolve_binding_activation_locked(
                    package_id,
                    mode,
                    access,
                    allow_network,
                    host_grant_ids,
                    allowed_mounts,
                    grant_dirs,
                    allow_local_unix_sockets,
                )?;
                let binding = self.bind_for_root_locked(package_id, mode, activation)?;
                let mut res = PackageCommandResult::base(
                    request_id.clone(),
                    true,
                    action,
                    format!("binding set to {}", binding.mode.as_str()),
                );
                res.package = self.cached_catalog().packages.get(package_id).cloned();
                res.binding = Some(binding);
                Ok(res)
            }
            PackageItemCommand::Upgrade { snapshot, .. } => {
                self.upgrade(request_id.clone(), package_id.to_string(), snapshot)
            }
            PackageItemCommand::Uninstall { .. } => self.remove_package(
                request_id.clone(),
                package_id.to_string(),
                PackageKind::Installed,
            ),
            PackageItemCommand::ApproveUpgrade {
                staged_id,
                expected_tree_sha256,
                ..
            } => {
                let target_id =
                    self.resolve_held_upgrade_id_locked(package_id, staged_id.as_deref())?;
                self.approve_staged_locked(
                    request_id.clone(),
                    &target_id,
                    expected_tree_sha256.as_deref(),
                )
            }
            PackageItemCommand::RejectUpgrade { staged_id, .. } => {
                let target_id =
                    self.resolve_held_upgrade_id_locked(package_id, staged_id.as_deref())?;
                self.reject_staged_locked(request_id.clone(), &target_id)
            }
        });

        match outcome {
            Ok(result) => {
                if let Some(reservation) = reservation {
                    reservation.complete(result.clone());
                } else {
                    self.state.lock().unwrap_or_else(|e| e.into_inner()).status =
                        format!("{}:{}", result.action, result.message);
                }
                Ok(result)
            }
            Err(error) => {
                if let Some(reservation) = reservation {
                    reservation.complete(PackageCommandResult::base(
                        request_id,
                        false,
                        action,
                        bounded_error_message(&error),
                    ));
                }
                Err(error)
            }
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "cohesive Active binding option preservation helper"
    )]
    fn resolve_binding_activation_locked(
        &self,
        package_id: &str,
        mode: RootBindingMode,
        access: FileserverMountAccess,
        allow_network: bool,
        host_grant_ids: Vec<String>,
        allowed_mounts: Vec<String>,
        grant_dirs: Option<Vec<FileserverGrantDir>>,
        allow_local_unix_sockets: Option<bool>,
    ) -> Result<Option<RootActivationOptions>> {
        if mode != RootBindingMode::Active {
            return Ok(None);
        }
        let existing_active = if grant_dirs.is_none() || allow_local_unix_sockets.is_none() {
            self.load_bindings_under_lock()?
                .remove(package_id)
                .filter(|binding| binding.mode == RootBindingMode::Active)
        } else {
            None
        };
        let preserved_grant_dirs = grant_dirs.unwrap_or_else(|| {
            existing_active
                .as_ref()
                .map(|binding| binding.grant_dirs.clone())
                .unwrap_or_default()
        });
        let preserved_unix_sockets = allow_local_unix_sockets.unwrap_or_else(|| {
            existing_active.is_some_and(|binding| binding.allow_local_unix_sockets)
        });
        Ok(Some(RootActivationOptions {
            access,
            allow_network,
            host_grant_ids,
            allowed_mounts,
            grant_dirs: preserved_grant_dirs,
            allow_local_unix_sockets: preserved_unix_sockets,
        }))
    }

    fn resolve_held_upgrade_id_locked(
        &self,
        package_id: &str,
        expected_staged_id: Option<&str>,
    ) -> Result<String> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(expected) = expected_staged_id {
            let entry = state.staged.get(expected).with_context(|| {
                format!("held upgrade `{expected}` not found for `{package_id}`")
            })?;
            ensure!(
                entry.review.kind == StagedReviewKind::Upgrade
                    && entry.review.package_id == package_id,
                "staged review `{expected}` is not a held upgrade for `{package_id}`"
            );
            return Ok(entry.review.staged_id.clone());
        }
        let found = state
            .staged
            .values()
            .find(|entry| {
                entry.review.kind == StagedReviewKind::Upgrade
                    && entry.review.package_id == package_id
            })
            .with_context(|| {
                format!("package `{package_id}` has no held upgrade awaiting review")
            })?;
        Ok(found.review.staged_id.clone())
    }

    // Request IDs are atomically reserved before dispatch via `RequestReservation`.

    fn stage_preview(
        &self,
        request_id: String,
        package_id: String,
        snapshot: PackageSnapshot,
    ) -> Result<PackageCommandResult> {
        let revision = fingerprint(&snapshot)?;
        let (files, materialization) = materialize_in_memory(&snapshot)?;
        let pinning_notes = analyze_runner_pinning(&materialization.facets, &files);
        let now = chrono::Utc::now();
        let record = record_from_materialization(
            package_id,
            revision,
            PackageKind::Installed,
            0,
            now,
            now,
            materialization,
        );
        let manifest_doc = record.manifest_doc();
        let mut res = PackageCommandResult::base(request_id, true, "stage", "staged preview");
        res.package = Some(record);
        res.staged_manifests = vec![manifest_doc];
        res.pinning_notes = pinning_notes;
        Ok(res)
    }

    fn stage_mcp_json(
        &self,
        request_id: String,
        raw_json: &str,
        allow_network: bool,
        package_id: Option<&str>,
        pin_versions: &BTreeMap<String, String>,
    ) -> Result<PackageCommandResult> {
        let pairs =
            snapshots_from_mcp_json_with_pins(raw_json, allow_network, package_id, pin_versions)?;
        let now = chrono::Utc::now();
        let mut records = Vec::with_capacity(pairs.len());
        let mut manifests = Vec::with_capacity(pairs.len());
        let mut pinning_notes = Vec::new();
        for (pkg_id, snapshot) in pairs {
            let revision = fingerprint(&snapshot)?;
            let (files, mut materialization) = materialize_in_memory(&snapshot)?;
            materialization.source_kind = "mcp_json".to_string();
            pinning_notes.extend(analyze_runner_pinning(&materialization.facets, &files));
            let record = record_from_materialization(
                pkg_id,
                revision,
                PackageKind::Installed,
                0,
                now,
                now,
                materialization,
            );
            manifests.push(record.manifest_doc());
            records.push(record);
        }
        let mut res = PackageCommandResult::base(
            request_id,
            true,
            "stage_mcp_json",
            format!("staged {} mcp package(s)", records.len()),
        );
        res.package = (records.len() == 1).then(|| records[0].clone());
        res.packages = records;
        res.staged_manifests = manifests;
        res.pinning_notes = pinning_notes;
        Ok(res)
    }

    fn import_mcp_json(
        &self,
        request_id: String,
        raw_json: &str,
        allow_network: bool,
        package_id: Option<&str>,
        pin_versions: &BTreeMap<String, String>,
    ) -> Result<PackageCommandResult> {
        let pairs =
            snapshots_from_mcp_json_with_pins(raw_json, allow_network, package_id, pin_versions)?;
        let sync_entries = pairs
            .into_iter()
            .map(|(pkg_id, snapshot)| PackageSyncEntry {
                package_id: pkg_id,
                snapshot,
            })
            .collect();
        self.sync_entries(
            request_id,
            sync_entries,
            false,
            Some("mcp_json"),
            Some("import_mcp_json"),
        )
    }

    fn verify_catalog(&self, request_id: String) -> Result<PackageCommandResult> {
        let current = self.cached_catalog();
        for record in current.packages.values() {
            self.store.verify_revision(record)?;
        }
        if let Some(root) = self.store.disk_root()
            && let Some(on_disk_lock) = load_lockfile(root)?
        {
            verify_lockfile_matches_catalog(&on_disk_lock, &current)?;
        }
        self.store.gc_unreferenced_revisions(&current)?;
        let mut res = PackageCommandResult::base(
            request_id,
            true,
            "verify",
            format!("verified ({} packages)", current.packages.len()),
        );
        res.catalog = Some(current);
        Ok(res)
    }
}

fn validate_request_id(value: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && value.len() <= 128
            && value.chars().all(
                |character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
            ),
        "invalid package request id"
    );
    Ok(())
}

fn validate_staged_id(value: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && value.len() <= 64
            && value
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
        "invalid staged review id `{value}`"
    );
    Ok(())
}

fn validate_command(command: &PackageCommand) -> Result<()> {
    validate_request_id(command.request_id())?;
    match command {
        PackageCommand::Install {
            package_id,
            snapshot,
            ..
        }
        | PackageCommand::Stage {
            package_id,
            snapshot,
            ..
        }
        | PackageCommand::Upgrade {
            package_id,
            snapshot,
            ..
        } => {
            validate_package_id(package_id)?;
            validate_snapshot(snapshot)
        }
        PackageCommand::ImportMcpJson {
            raw_json,
            package_id,
            ..
        }
        | PackageCommand::StageMcpJson {
            raw_json,
            package_id,
            ..
        } => {
            ensure!(
                !raw_json.trim().is_empty(),
                "mcp.json input must not be empty"
            );
            if let Some(pkg) = package_id.as_deref() {
                validate_package_id(pkg)?;
            }
            Ok(())
        }
        PackageCommand::Uninstall { package_id, .. } | PackageCommand::Bind { package_id, .. } => {
            validate_package_id(package_id)
        }
        PackageCommand::List { .. }
        | PackageCommand::Verify { .. }
        | PackageCommand::SyncLocked { .. } => Ok(()),
        PackageCommand::Sync { packages, .. } => {
            for entry in packages {
                validate_package_id(&entry.package_id)?;
                validate_snapshot(&entry.snapshot)?;
            }
            Ok(())
        }
        PackageCommand::TapAdd { alias, url, .. } => {
            validate_tap_alias(alias)?;
            validate_remote_url(url, "tap")
        }
        PackageCommand::ApproveTapTofu {
            alias,
            expected_fingerprint,
            ..
        } => {
            validate_tap_alias(alias)?;
            ensure!(
                !expected_fingerprint.trim().is_empty(),
                "expected_fingerprint must not be empty"
            );
            Ok(())
        }
        PackageCommand::TapSync { alias, .. } => {
            if let Some(a) = alias.as_deref() {
                validate_tap_alias(a)?;
            }
            Ok(())
        }
        PackageCommand::TapRemove { alias, .. } => validate_tap_alias(alias),
        PackageCommand::Search { tap, .. } => {
            if let Some(a) = tap.as_deref() {
                validate_tap_alias(a)?;
            }
            Ok(())
        }
        PackageCommand::StageRemote { package_ref, .. }
        | PackageCommand::InstallRemote { package_ref, .. }
        | PackageCommand::UpgradeRemote { package_ref, .. } => {
            let _ = parse_package_ref(package_ref)?;
            Ok(())
        }
        PackageCommand::ApproveStaged { staged_id, .. }
        | PackageCommand::RejectStaged { staged_id, .. } => validate_staged_id(staged_id),
    }
}

pub(super) fn bounded_error_message(error: &anyhow::Error) -> String {
    const LIMIT: usize = 1_024;
    let message = format!("{error:#}");
    if message.len() <= LIMIT {
        return message;
    }
    let mut end = LIMIT;
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &message[..end])
}
