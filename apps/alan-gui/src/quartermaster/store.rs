//! Store orchestration for the pure-`aP` Quartermaster (`/mnt/package`) Desktop Tile.

use std::path::PathBuf;

use nsh_core::prelude::*;

use crate::desktop::Target;
use crate::host_runner::ManagedHost;
use crate::state::{Link, Store, spawn_detached};
use crate::worker::Intent;

use super::ap_client::{preview_mcp_json_local, set_host_secret_via_stdin};
use super::types::{
    BindingMode, FacetFilter, InstallSourceTab, InstalledPackageView, MountAccess,
    QuartermasterIntent, QuartermasterOp, QuartermasterUpdate,
};

/// Snapshot of a package's root binding observed when first attached to the current Host boot.
/// Root package bindings are applied at Host boot (`apply_root_package_bindings`), so edits
/// update saved configuration pending a Host restart rather than hot-reloading live services.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveBindingSnapshot {
    pub mode: BindingMode,
    pub access: MountAccess,
    pub allow_network: bool,
    pub revision: String,
}

impl EffectiveBindingSnapshot {
    pub fn from_pkg(pkg: &InstalledPackageView) -> Self {
        Self {
            mode: pkg.binding.mode,
            access: pkg.binding.access,
            allow_network: pkg.binding.allow_network,
            revision: pkg.manifest.revision.clone(),
        }
    }

    pub fn summary(&self) -> String {
        let net = if self.allow_network {
            "Network allowed"
        } else {
            "Confined"
        };
        let acc = match self.access {
            MountAccess::ReadOnly => "ReadOnly",
            MountAccess::ReadWrite => "ReadWrite",
        };
        match self.mode {
            BindingMode::Active => format!("Active · {acc} · {net}"),
            BindingMode::Manuals => "Manuals (RO /man)".into(),
            BindingMode::Catalog => "Catalog (disabled)".into(),
        }
    }
}

impl Store {
    /// Returns true if `boot_key` names a currently live attached Host in `self.instances`.
    pub(crate) fn is_live_boot_key(&self, boot_key: &str) -> bool {
        self.instances.with_untracked(|list| {
            list.iter()
                .any(|i| i.key() == boot_key && i.link == Link::Live)
        })
    }

    /// Returns `true` when `boot_key` names a paired remote proxy Host (whose Host Store and
    /// Memory Store live on the remote machine rather than this local workstation).
    pub(crate) fn is_remote_boot_key(&self, boot_key: &str) -> bool {
        let proxy_owner = self.instances.with_untracked(|list| {
            list.iter()
                .find(|i| i.key() == boot_key)
                .is_some_and(|i| i.candidate.status.owner_kind == "remote_proxy")
        });
        proxy_owner
            || self
                .remote
                .with_untracked(|r| r.attachment_for_boot(boot_key).is_some())
    }

    /// Reactive check: `true` when `Quartermaster` is currently bound to a paired remote Host.
    pub(crate) fn quartermaster_bound_is_remote(&self) -> bool {
        let Some(boot_key) = self.quartermaster.with(|qm| qm.bound_boot.clone()) else {
            return false;
        };
        let proxy_owner = self.instances.with(|list| {
            list.iter()
                .find(|i| i.key() == boot_key)
                .is_some_and(|i| i.candidate.status.owner_kind == "remote_proxy")
        });
        proxy_owner
            || self
                .remote
                .with(|r| r.attachment_for_boot(&boot_key).is_some())
    }

    /// Resolves the live Host boot key currently displayed by the `Quartermaster` tile.
    ///
    /// Fails closed (`None`) when `bound_boot` is unset or disconnected instead of silently
    /// retargeting mutations to a different focused Host.
    pub(crate) fn quartermaster_bound_boot_key(&self) -> Option<String> {
        let bound = self
            .quartermaster
            .with_untracked(|qm| qm.bound_boot.clone())?;
        self.is_live_boot_key(&bound).then_some(bound)
    }

    /// Resolves `bound_boot` for a Quartermaster mutation or surfaces a clear fail-closed toast.
    pub(super) fn require_quartermaster_bound_boot(&self, offline_toast: &str) -> Option<String> {
        if let Some(key) = self.quartermaster_bound_boot_key() {
            return Some(key);
        }
        let had_bound = self
            .quartermaster
            .with_untracked(|qm| qm.bound_boot.is_some());
        if had_bound {
            self.toast.set(Some((
                "The Host shown in Quartermaster is no longer connected — refresh to rebind."
                    .into(),
                false,
            )));
        } else {
            self.toast.set(Some((offline_toast.to_string(), false)));
            self.ensure_canonical_host_for_tile();
        }
        None
    }

    /// Returns a live attached boot key suitable for `/mnt/package` or `/mnt/mem` `aP` operations.
    pub(crate) fn live_system_boot_key(&self) -> Option<String> {
        if let Some(inst) = self.focused()
            && inst.link == Link::Live
        {
            return Some(inst.key().to_string());
        }
        if let Some(inst) = self.canonical_instance()
            && inst.link == Link::Live
        {
            return Some(inst.key().to_string());
        }
        self.instances.with_untracked(|list| {
            list.iter()
                .find(|i| i.link == Link::Live)
                .map(|i| i.key().to_string())
        })
    }

    /// Ensures a live `aP` Host attachment exists (attaching to or lazily starting the canonical
    /// single-instance Host on explicit user action) without stealing focus from utility tiles.
    pub(crate) fn ensure_canonical_host_for_tile(&self) {
        if self.quitting.get_untracked() || self.live_system_boot_key().is_some() {
            return;
        }
        if self.canonical_instance().is_some() {
            return;
        }
        if let Ok(candidate) = crate::discovery::inspect_canonical() {
            self.attach(candidate);
            return;
        }
        let store = *self;
        let posture = self.default_posture.get_untracked();
        spawn_detached(async move {
            let booted = blocking(
                move || -> anyhow::Result<(Option<ManagedHost>, crate::discovery::Candidate)> {
                    if let Ok(cand) = crate::discovery::inspect_canonical() {
                        return Ok((None, cand));
                    }
                    match ManagedHost::spawn_canonical(posture) {
                        Ok(host) => {
                            let cand = host.candidate.clone();
                            Ok((Some(host), cand))
                        }
                        Err(err) => {
                            let cand = crate::discovery::inspect_canonical().map_err(|_| err)?;
                            Ok((None, cand))
                        }
                    }
                },
            )
            .await;
            if store.quitting.get_untracked() {
                if let Ok(Ok((Some(host), _))) = booted {
                    store.drain_resources(vec![], Some(host));
                }
                return;
            }
            match booted {
                Ok(Ok((Some(host), _))) => store.attach_canonical_owned(host),
                Ok(Ok((None, candidate))) => store.attach(candidate),
                Ok(Err(err)) => {
                    store.toast.set(Some((
                        format!("Could not connect to Alan Host: {err:#}"),
                        false,
                    )));
                }
                Err(err) => {
                    store.toast.set(Some((
                        format!("Could not connect to Alan Host: {err}"),
                        false,
                    )));
                }
            }
        });
    }

    /// Open or focus the singleton `Quartermaster` (`/mnt/package`) Desktop Tile.
    pub fn open_quartermaster(&self) {
        self.desktop.menu.set(None);
        self.quartermaster_open.set(true);
        self.open_tile(Target::Quartermaster, false);
        self.refresh_quartermaster();
    }

    /// Close the `Quartermaster` Desktop Tile and invalidate any in-flight manual read.
    pub fn close_quartermaster(&self) {
        self.quartermaster.update(|qm| {
            qm.manual_request_seq = qm.manual_request_seq.wrapping_add(1);
            qm.manual_loading = false;
        });
        self.quartermaster_open.set(false);
        self.dismiss_target(&Target::Quartermaster);
    }

    /// Refresh `/mnt/package/installed/*` over `aP`, rebinding to the active live Host.
    pub fn refresh_quartermaster(&self) {
        let Some(key) = self.live_system_boot_key() else {
            self.quartermaster.update(|qm| {
                qm.loading = true;
                qm.error = None;
            });
            self.ensure_canonical_host_for_tile();
            return;
        };
        self.refresh_quartermaster_for_boot(key);
    }

    /// Refresh `Quartermaster` keeping the currently displayed Host if it is still live,
    /// and rebinding to the active live Host only when unbound or after that Host disconnected.
    pub fn refresh_quartermaster_preserving_live_bound(&self) {
        if let Some(key) = self.quartermaster_bound_boot_key() {
            self.refresh_quartermaster_for_boot(key);
        } else {
            self.refresh_quartermaster();
        }
    }

    /// Fetch installed packages for `key` into the per-Host cache without rebinding or mutating
    /// Quartermaster's currently displayed Host (used by Composer slash suggestions).
    pub(crate) fn fetch_quartermaster_packages_for_boot_cache(&self, key: String) {
        if !self.is_live_boot_key(&key) {
            return;
        }
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::FetchHostPackages,
        }));
    }

    /// Purge cached per-Host package entries when a Host disconnects or detaches.
    pub(crate) fn clear_quartermaster_host_cache(&self, key: &str) {
        self.quartermaster.update(|qm| {
            qm.packages_by_boot.remove(key);
        });
    }

    /// Refresh `/mnt/package/installed/*` strictly on `key` (preserving the displayed Host).
    pub(crate) fn refresh_quartermaster_for_boot(&self, key: String) {
        if !self.is_live_boot_key(&key) {
            return;
        }
        let mut request_seq = 0;
        self.quartermaster.update(|qm| {
            let switched = qm.bound_boot.as_deref() != Some(key.as_str());
            qm.bound_boot = Some(key.clone());
            qm.list_request_seq = qm.list_request_seq.wrapping_add(1);
            request_seq = qm.list_request_seq;
            qm.loading = true;
            qm.error = None;
            if switched {
                qm.packages.clear();
                qm.boot_snapshot_captured = false;
                qm.effective_at_boot.clear();
                qm.selected_id = None;
                qm.manual_request_seq = qm.manual_request_seq.wrapping_add(1);
                qm.selected_manual = None;
                qm.manual_content = None;
                qm.manual_loading = false;
                qm.manual_error = None;
                qm.secret_target_id = None;
                qm.secret_draft.clear();
                qm.phase2.taps.clear();
                qm.phase2.lock_doc = None;
                qm.phase2.staged_reviews.clear();
                qm.phase2.selected_review_id = None;
                qm.phase2.pending_tofu = None;
                qm.last_event_seq = 0;
            }
        });
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::Refresh { request_seq },
        }));
    }

    /// Select a package in `Quartermaster` and automatically load its first manual over `aP`.
    pub fn select_quartermaster_package(&self, package_id: String) {
        let first_manual = self.quartermaster.with_untracked(|qm| {
            qm.packages
                .iter()
                .find(|p| p.id == package_id)
                .and_then(|p| p.manual_paths.first().cloned())
        });
        self.quartermaster.update(|qm| {
            qm.selected_id = Some(package_id.clone());
            qm.install_open = false;
            qm.secret_target_id = None;
            qm.secret_draft.clear();
            qm.manual_request_seq = qm.manual_request_seq.wrapping_add(1);
            qm.selected_manual = first_manual.clone();
            qm.manual_content = None;
            qm.manual_error = None;
            qm.manual_loading = first_manual.is_some();
        });
        if let Some(manual_path) = first_manual {
            self.read_quartermaster_manual(package_id, manual_path);
        }
    }

    /// Read one manual file under `/mnt/package/installed/<pkg>/man/<manual_path>` over `aP`.
    pub fn read_quartermaster_manual(&self, package_id: String, manual_path: String) {
        let Some(key) = self.quartermaster_bound_boot_key() else {
            return;
        };
        let mut request_seq = 0;
        self.quartermaster.update(|qm| {
            qm.manual_request_seq = qm.manual_request_seq.wrapping_add(1);
            request_seq = qm.manual_request_seq;
            qm.selected_manual = Some(manual_path.clone());
            qm.manual_loading = true;
            qm.manual_error = None;
        });
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::ReadManual {
                request_seq,
                package_id,
                manual_path,
            },
        }));
    }

    /// Update the active facet filter chip in `Quartermaster`.
    pub fn set_quartermaster_filter(&self, filter: FacetFilter) {
        self.quartermaster.update(|qm| qm.filter = filter);
    }

    /// Commit a package binding mutation (`Catalog` | `Manuals` | `Active`, `ro` | `rw`, `allow_network`)
    /// directly via `/mnt/package/installed/<pkg>/ctl`, preserving existing host grants & allowed mounts.
    pub fn set_quartermaster_binding(
        &self,
        package_id: String,
        mode: BindingMode,
        access: MountAccess,
        allow_network: bool,
    ) {
        let Some(key) =
            self.require_quartermaster_bound_boot("Connect to an Alan Host before changing grants")
        else {
            return;
        };
        let (host_grant_ids, allowed_mounts) = self
            .quartermaster
            .with_untracked(|qm| qm.preserved_binding_grants(&package_id));
        self.quartermaster.update(|qm| qm.mutating = true);
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::SetBinding {
                package_id,
                mode,
                access,
                allow_network,
                host_grant_ids,
                allowed_mounts,
            },
        }));
    }

    /// Open the Install / Import sheet in `Quartermaster`.
    pub fn open_quartermaster_install(&self, tab: InstallSourceTab) {
        self.quartermaster.update(|qm| {
            qm.install_open = true;
            qm.install_tab = tab;
            qm.stage_error = None;
            qm.manual_request_seq = qm.manual_request_seq.wrapping_add(1);
            qm.manual_loading = false;
        });
    }

    /// Stage a local package or `SKILL.md` bundle via `/mnt/package/ctl` for pre-install Capability Bill preview.
    pub fn stage_quartermaster_dir(&self, dir: PathBuf, package_id: Option<String>) {
        let Some(key) = self.quartermaster_bound_boot_key() else {
            let msg = if self
                .quartermaster
                .with_untracked(|qm| qm.bound_boot.is_some())
            {
                "The Host shown in Quartermaster is no longer connected — refresh to rebind."
            } else {
                "Connect to an Alan Host to preview local packages."
            };
            self.quartermaster.update(|qm| {
                qm.stage_error = Some(msg.into());
            });
            return;
        };
        self.quartermaster.update(|qm| {
            qm.mutating = true;
            qm.stage_error = None;
        });
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::StageDir { dir, package_id },
        }));
    }

    /// Install a local package or `SKILL.md` bundle into Catalog via `/mnt/package/ctl`.
    pub fn install_quartermaster_dir(&self, dir: PathBuf, package_id: Option<String>) {
        let Some(key) =
            self.require_quartermaster_bound_boot("Connect to an Alan Host before installing")
        else {
            return;
        };
        self.quartermaster.update(|qm| {
            qm.mutating = true;
            qm.stage_error = None;
        });
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::InstallDir { dir, package_id },
        }));
    }

    /// Preview an `mcp.json` snippet via `/mnt/package/ctl` `stage_mcp_json` (plus instant local fallback).
    pub fn stage_quartermaster_mcp_json(&self, raw_json: String, allow_network: bool) {
        match preview_mcp_json_local(&raw_json) {
            Ok(local_preview) => {
                self.quartermaster.update(|qm| {
                    qm.stage_preview = local_preview;
                    qm.stage_error = None;
                });
            }
            Err(err) => {
                self.quartermaster.update(|qm| {
                    qm.stage_preview.clear();
                    qm.stage_error = Some(format!("{err:#}"));
                });
                return;
            }
        }
        if let Some(key) = self.quartermaster_bound_boot_key() {
            self.quartermaster.update(|qm| qm.mutating = true);
            self.send(Intent::Quartermaster(QuartermasterIntent {
                key,
                op: QuartermasterOp::StageMcpJson {
                    raw_json,
                    allow_network,
                },
            }));
        }
    }

    /// Import an `mcp.json` snippet into Catalog via `/mnt/package/ctl` `import_mcp_json` (zero runtime authority).
    pub fn import_quartermaster_mcp_json(&self, raw_json: String, allow_network: bool) {
        let Some(key) = self
            .require_quartermaster_bound_boot("Connect to an Alan Host before importing mcp.json")
        else {
            return;
        };
        self.quartermaster.update(|qm| {
            qm.mutating = true;
            qm.stage_error = None;
        });
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::ImportMcpJson {
                raw_json,
                allow_network,
            },
        }));
    }

    /// Uninstall an operator-installed package via `/mnt/package/installed/<pkg>/ctl`.
    pub fn uninstall_quartermaster_package(&self, package_id: String) {
        let Some(key) =
            self.require_quartermaster_bound_boot("Connect to an Alan Host before uninstalling")
        else {
            return;
        };
        self.quartermaster.update(|qm| qm.mutating = true);
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::Uninstall { package_id },
        }));
    }

    /// Store a declared Host Store secret strictly over stdin to `alan q set-secret <credential_id>`.
    /// Never passes secret values in CLI arguments or `/mnt/package`, wipes the UI draft immediately,
    /// and fails closed when Quartermaster is bound to a paired remote Host.
    pub fn save_quartermaster_secret(&self, credential_id: String, secret: String) {
        self.quartermaster.update(|qm| qm.secret_draft.clear());
        let Some(boot_key) = self.require_quartermaster_bound_boot(
            "Connect to a local Alan Host before configuring Host Store secrets.",
        ) else {
            self.quartermaster.update(|qm| qm.secret_target_id = None);
            return;
        };
        if self.is_remote_boot_key(&boot_key) {
            self.quartermaster.update(|qm| qm.secret_target_id = None);
            self.toast.set(Some((
                format!(
                    "Remote Host secrets cannot be written from this machine — run `alan q set-secret {credential_id}` directly on the remote Host."
                ),
                false,
            )));
            return;
        }
        let store = *self;
        self.quartermaster.update(|qm| qm.mutating = true);
        spawn_detached(async move {
            let cid = credential_id.clone();
            let res = blocking(move || set_host_secret_via_stdin(&cid, &secret)).await;
            store.quartermaster.update(|qm| {
                qm.mutating = false;
                if matches!(&res, Ok(Ok(()))) {
                    qm.secret_target_id = None;
                }
            });
            match res {
                Ok(Ok(())) => {
                    store.toast.set(Some((
                        format!("Stored Host Store secret `{credential_id}`"),
                        true,
                    )));
                    store.refresh_quartermaster_for_boot(boot_key);
                }
                Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                Err(err) => store.toast.set(Some((format!("{err}"), false))),
            }
        });
    }

    /// Open or focus an adjacent `Target::Namespace` tile at a package's live `/mnt/<id>` tree.
    pub fn jump_to_namespace_mount(&self, mount_path: &str) {
        let clean = mount_path.trim();
        if !clean.starts_with("/mnt/") || clean.contains("..") {
            self.toast
                .set(Some(("Invalid service mount path".into(), false)));
            return;
        }
        let Some(key) = self
            .require_quartermaster_bound_boot("Connect to a running Alan Host to browse mounts")
        else {
            return;
        };
        self.browse(key, clean.to_string());
    }

    /// Open native folder picker for Local Directory or `SKILL.md` Bundle install.
    pub fn pick_quartermaster_source_dir(&self) {
        if nsh_ui_sdk::is_agent_action_in_progress() {
            return;
        }
        let store = *self;
        spawn_detached(async move {
            if let Ok(Some(dir)) = file_dialog()
                .title("Select package or SKILL.md folder")
                .button_label("Select")
                .open_folder()
                .await
            {
                let display = dir.display().to_string();
                let explicit_name = store
                    .quartermaster
                    .with_untracked(|qm| qm.install_name_draft.clone());
                store.quartermaster.update(|qm| {
                    qm.install_dir_draft = display;
                });
                store.stage_quartermaster_dir(
                    dir,
                    (!explicit_name.trim().is_empty()).then_some(explicit_name),
                );
            }
        });
    }

    /// Apply worker `aP` updates for `Quartermaster` on the UI thread.
    pub(crate) fn apply_quartermaster_update(&self, update: QuartermasterUpdate) {
        match update {
            QuartermasterUpdate::PackagesLoaded {
                key,
                request_seq,
                packages,
            } => {
                let mut auto_read: Option<(String, String)> = None;
                self.quartermaster.update(|qm| {
                    if qm.bound_boot.as_deref() != Some(key.as_str())
                        || qm.list_request_seq != request_seq
                    {
                        return;
                    }
                    qm.loading = false;
                    qm.mutating = false;
                    qm.error = None;
                    if !qm.boot_snapshot_captured {
                        qm.effective_at_boot.clear();
                        for pkg in &packages {
                            qm.effective_at_boot.insert(
                                pkg.id.clone(),
                                super::types::EffectiveBindingSnapshot::from_pkg(pkg),
                            );
                        }
                        qm.boot_snapshot_captured = true;
                    }
                    let selected_still_exists = qm
                        .selected_id
                        .as_deref()
                        .is_some_and(|id| packages.iter().any(|p| p.id == id));
                    if !selected_still_exists {
                        qm.selected_id = packages.first().map(|p| p.id.clone());
                        qm.manual_request_seq = qm.manual_request_seq.wrapping_add(1);
                        qm.selected_manual = None;
                        qm.manual_content = None;
                        qm.manual_loading = false;
                    }
                    if let Some(sel_id) = qm.selected_id.clone()
                        && let Some(pkg) = packages.iter().find(|p| p.id == sel_id)
                        && qm.selected_manual.is_none()
                        && let Some(first_man) = pkg.manual_paths.first().cloned()
                    {
                        qm.selected_manual = Some(first_man.clone());
                        qm.manual_loading = true;
                        auto_read = Some((sel_id, first_man));
                    }
                    qm.packages_by_boot.insert(key, packages.clone());
                    qm.packages = packages;
                });
                if let Some((pkg_id, man_path)) = auto_read {
                    self.read_quartermaster_manual(pkg_id, man_path);
                }
            }
            QuartermasterUpdate::HostPackagesLoaded { key, packages } => {
                if !self.is_live_boot_key(&key) {
                    return;
                }
                self.quartermaster.update(|qm| {
                    qm.packages_by_boot.insert(key, packages);
                });
            }
            QuartermasterUpdate::PackagesError {
                key,
                request_seq,
                message,
            } => {
                self.quartermaster.update(|qm| {
                    if qm.bound_boot.as_deref() != Some(key.as_str())
                        || qm.list_request_seq != request_seq
                    {
                        return;
                    }
                    qm.loading = false;
                    qm.mutating = false;
                    qm.error = Some(message);
                });
            }
            QuartermasterUpdate::ManualLoaded {
                key,
                request_seq,
                package_id,
                manual_path,
                content,
            } => {
                self.quartermaster.update(|qm| {
                    if qm.bound_boot.as_deref() != Some(key.as_str())
                        || qm.manual_request_seq != request_seq
                    {
                        return;
                    }
                    if qm.selected_id.as_deref() == Some(package_id.as_str())
                        && qm.selected_manual.as_deref() == Some(manual_path.as_str())
                    {
                        qm.manual_loading = false;
                        match content {
                            Ok(text) => {
                                qm.manual_content = Some(text);
                                qm.manual_error = None;
                            }
                            Err(err) => {
                                qm.manual_content = None;
                                qm.manual_error = Some(err);
                            }
                        }
                    }
                });
            }
            QuartermasterUpdate::StagePreview { key, items } => {
                self.quartermaster.update(|qm| {
                    if qm.bound_boot.as_deref() != Some(key.as_str()) {
                        return;
                    }
                    qm.mutating = false;
                    match items {
                        Ok(list) => {
                            qm.stage_preview = list;
                            qm.stage_error = None;
                        }
                        Err(err) => {
                            qm.stage_preview.clear();
                            qm.stage_error = Some(err);
                        }
                    }
                });
            }
            QuartermasterUpdate::OpResult {
                key,
                ok,
                message,
                installed_ids,
                refresh,
            } => {
                let matches_bound = self
                    .quartermaster
                    .with_untracked(|qm| qm.bound_boot.as_deref() == Some(key.as_str()));
                if !matches_bound {
                    return;
                }
                self.quartermaster.update(|qm| {
                    qm.mutating = false;
                    if ok && !installed_ids.is_empty() {
                        qm.install_open = false;
                        qm.mcp_json_draft.clear();
                        qm.install_dir_draft.clear();
                        qm.install_name_draft.clear();
                        qm.stage_preview.clear();
                        qm.stage_error = None;
                        if let Some(first) = installed_ids.first() {
                            qm.selected_id = Some(first.clone());
                            qm.manual_request_seq = qm.manual_request_seq.wrapping_add(1);
                            qm.selected_manual = None;
                            qm.manual_content = None;
                            qm.manual_loading = false;
                        }
                    }
                });
                self.toast.set(Some((message, ok)));
                if refresh {
                    self.refresh_quartermaster_for_boot(key);
                }
            }
            QuartermasterUpdate::EventReceived { key, event } => {
                let (should_refresh_bound, should_refresh_cache) =
                    self.quartermaster.with_untracked(|qm| {
                        let is_bound = qm.bound_boot.as_deref() == Some(key.as_str());
                        let refresh_bound = self.quartermaster_open.get_untracked()
                            && is_bound
                            && event.seq > qm.last_event_seq;
                        let refresh_cache = !is_bound && qm.packages_by_boot.contains_key(&key);
                        (refresh_bound, refresh_cache)
                    });
                self.quartermaster.update(|qm| {
                    if qm.bound_boot.as_deref() == Some(key.as_str())
                        && event.seq > qm.last_event_seq
                    {
                        qm.last_event_seq = event.seq;
                    }
                });
                if should_refresh_bound {
                    self.refresh_quartermaster_for_boot(key);
                } else if should_refresh_cache {
                    self.fetch_quartermaster_packages_for_boot_cache(key);
                }
            }
            QuartermasterUpdate::Phase2(phase2) => {
                self.apply_quartermaster_phase2_update(phase2);
            }
        }
    }
}

#[cfg(test)]
mod boot_binding_tests {
    use super::*;
    use crate::quartermaster::types::{PackageBindingDoc, PackageManifestDoc};

    fn mk_active_pkg(
        id: &str,
        mode: BindingMode,
        access: MountAccess,
        allow_network: bool,
    ) -> InstalledPackageView {
        InstalledPackageView {
            id: id.into(),
            manifest: PackageManifestDoc {
                id: id.into(),
                revision: "rev-1".into(),
                ..Default::default()
            },
            binding: PackageBindingDoc {
                package_id: id.into(),
                mode,
                access,
                allow_network,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn saved_binding_edits_preserve_boot_effective_grants_until_fresh_host_boot() {
        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (super::super::inspector::render_inspector(store), store)
        });

        harness.with_agent(move |_| {
            let boot1 =
                crate::agent_bridge::tests::mock_live_instance("boot-1", "/agent/1", "/agent/1");
            let boot2 =
                crate::agent_bridge::tests::mock_live_instance("boot-2", "/agent/2", "/agent/2");
            store.instances.set(vec![boot1, boot2]);
            store.select_instance("boot-1");
            store.refresh_quartermaster();

            // 1. Initial load on boot-1 captures boot-effective snapshot (`Active · ReadWrite · Network allowed`).
            let initial =
                mk_active_pkg("github", BindingMode::Active, MountAccess::ReadWrite, true);
            let seq1 = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-1".into(),
                request_seq: seq1,
                packages: vec![initial.clone()],
            });
            assert!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.pending_restart_diff(&initial).is_none()),
                "unchanged boot-time grants should not show pending restart"
            );

            // 2. Saving a narrower binding (`Active · ReadOnly · Confined`) on the same running Host
            //    must keep boot-effective grants visible and flag Restart Host to apply.
            let restricted =
                mk_active_pkg("github", BindingMode::Active, MountAccess::ReadOnly, false);
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-1".into(),
                request_seq: seq1,
                packages: vec![restricted.clone()],
            });
            let (eff, saved) = store
                .quartermaster
                .with_untracked(|qm| qm.pending_restart_diff(&restricted))
                .expect("saved grant edit on running Host must report pending restart diff");
            assert_eq!(
                eff.as_ref().map(|e| e.summary()),
                Some("Active · ReadWrite · Network allowed".into())
            );
            assert_eq!(saved.summary(), "Active · ReadOnly · Confined");

            // 3. Rebinding to a fresh Host boot (`boot-2`) resets `effective_at_boot` and clears drift.
            store.refresh_quartermaster_for_boot("boot-2".into());
            let seq2 = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-2".into(),
                request_seq: seq2,
                packages: vec![restricted.clone()],
            });
            assert!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.pending_restart_diff(&restricted).is_none()),
                "fresh Host boot applies saved grants and clears pending restart banner"
            );
        });
        harness.flush_tasks();
    }

    #[test]
    fn composer_manual_suggestions_stay_scoped_to_target_host_without_rebinding_quartermaster() {
        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (view(), store)
        });

        harness.with_agent(move |_| {
            let mut rx = store.record_intents();
            let host_a =
                crate::agent_bridge::tests::mock_live_instance("boot-a", "/agent/1", "/agent/1");
            let host_b =
                crate::agent_bridge::tests::mock_live_instance("boot-b", "/agent/2", "/agent/2");
            store.instances.set(vec![host_a, host_b]);
            store.select_instance("boot-a");

            // Quartermaster binds to Host A and loads manual `alpha`.
            store.open_quartermaster();
            let seq_a = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            let mut pkg_a = mk_active_pkg(
                "alpha-pkg",
                BindingMode::Active,
                MountAccess::ReadOnly,
                false,
            );
            pkg_a.manual_paths = vec!["alpha/SKILL.md".into()];
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-a".into(),
                request_seq: seq_a,
                packages: vec![pkg_a],
            });
            while rx.try_recv().is_ok() {}

            // On Host A, composer suggests `/alpha`.
            let hits_a = crate::canvas::composer::slash_popover_items(store, "/alp");
            assert_eq!(hits_a.len(), 1);
            assert_eq!(hits_a[0].0, "/alpha");

            // Focus switches to Host B while Quartermaster stays bound to Host A.
            store.select_instance("boot-b");
            // Before Host B's cache arrives, Host A's `/alpha` MUST NOT leak into Host B's composer.
            assert!(
                crate::canvas::composer::slash_popover_items(store, "/alp").is_empty(),
                "Host A manuals must never appear in Host B's composer"
            );

            // Background cache fetch for Host B targets Host B without rebinding Quartermaster.
            store.fetch_quartermaster_packages_for_boot_cache("boot-b".into());
            match rx.try_recv().expect("expected Host B cache fetch intent") {
                Intent::Quartermaster(qm) => {
                    assert_eq!(qm.key, "boot-b");
                    assert!(matches!(qm.op, QuartermasterOp::FetchHostPackages));
                }
                other => panic!("expected Quartermaster FetchHostPackages, got {other:?}"),
            }
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.bound_boot.clone()),
                Some("boot-a".into()),
                "Quartermaster tile must remain bound to Host A"
            );

            // Host B packages arrive in per-Host cache: Host B composer shows ONLY `/beta`, never `/alpha`.
            let mut pkg_b = mk_active_pkg(
                "beta-pkg",
                BindingMode::Active,
                MountAccess::ReadOnly,
                false,
            );
            pkg_b.manual_paths = vec!["beta/SKILL.md".into()];
            store.apply_quartermaster_update(QuartermasterUpdate::HostPackagesLoaded {
                key: "boot-b".into(),
                packages: vec![pkg_b],
            });
            assert!(crate::canvas::composer::slash_popover_items(store, "/alp").is_empty());
            let hits_b = crate::canvas::composer::slash_popover_items(store, "/bet");
            assert_eq!(hits_b.len(), 1);
            assert_eq!(hits_b[0].0, "/beta");
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.bound_boot.clone()),
                Some("boot-a".into())
            );
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.packages.first().map(|p| p.id.clone())),
                Some("alpha-pkg".into())
            );
        });
    }
}
