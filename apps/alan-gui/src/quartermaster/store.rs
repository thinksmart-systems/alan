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

    /// Close the `Quartermaster` Desktop Tile.
    pub fn close_quartermaster(&self) {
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

    /// Refresh `/mnt/package/installed/*` strictly on `key` (preserving the displayed Host).
    pub(crate) fn refresh_quartermaster_for_boot(&self, key: String) {
        if !self.is_live_boot_key(&key) {
            return;
        }
        self.quartermaster.update(|qm| {
            let switched = qm.bound_boot.as_deref() != Some(key.as_str());
            qm.bound_boot = Some(key.clone());
            qm.loading = true;
            qm.error = None;
            if switched {
                qm.packages.clear();
                qm.boot_snapshot_captured = false;
                qm.effective_at_boot.clear();
                qm.selected_id = None;
                qm.selected_manual = None;
                qm.manual_content = None;
                qm.manual_error = None;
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
            op: QuartermasterOp::Refresh,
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
        self.quartermaster.update(|qm| {
            qm.selected_manual = Some(manual_path.clone());
            qm.manual_loading = true;
            qm.manual_error = None;
        });
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::ReadManual {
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
    /// Never passes secret values in CLI arguments or `/mnt/package`, and immediately wipes the UI draft.
    pub fn save_quartermaster_secret(&self, credential_id: String, secret: String) {
        let store = *self;
        self.quartermaster.update(|qm| {
            qm.mutating = true;
            qm.secret_draft.clear();
        });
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
                    if let Some(bound) = store.quartermaster_bound_boot_key() {
                        store.refresh_quartermaster_for_boot(bound);
                    } else {
                        store.refresh_quartermaster();
                    }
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
            .quartermaster_bound_boot_key()
            .or_else(|| self.live_system_boot_key())
        else {
            self.toast.set(Some((
                "Connect to a running Alan Host to browse mounts".into(),
                false,
            )));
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
            QuartermasterUpdate::PackagesLoaded { key, packages } => {
                let mut auto_read: Option<(String, String)> = None;
                self.quartermaster.update(|qm| {
                    if qm.bound_boot.as_deref() != Some(key.as_str()) {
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
                        qm.selected_manual = None;
                        qm.manual_content = None;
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
                    qm.packages = packages;
                });
                if let Some((pkg_id, man_path)) = auto_read {
                    self.read_quartermaster_manual(pkg_id, man_path);
                }
            }
            QuartermasterUpdate::PackagesError { key, message } => {
                self.quartermaster.update(|qm| {
                    if qm.bound_boot.as_deref() != Some(key.as_str()) {
                        return;
                    }
                    qm.loading = false;
                    qm.mutating = false;
                    qm.error = Some(message);
                });
            }
            QuartermasterUpdate::ManualLoaded {
                key,
                package_id,
                manual_path,
                content,
            } => {
                self.quartermaster.update(|qm| {
                    if qm.bound_boot.as_deref() != Some(key.as_str()) {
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
                            qm.selected_manual = None;
                            qm.manual_content = None;
                        }
                    }
                });
                self.toast.set(Some((message, ok)));
                if refresh {
                    self.refresh_quartermaster_for_boot(key);
                }
            }
            QuartermasterUpdate::EventReceived { key, event } => {
                let should_refresh = self.quartermaster.with_untracked(|qm| {
                    self.quartermaster_open.get_untracked()
                        && qm.bound_boot.as_deref() == Some(key.as_str())
                        && event.seq > qm.last_event_seq
                });
                self.quartermaster.update(|qm| {
                    if qm.bound_boot.as_deref() == Some(key.as_str())
                        && event.seq > qm.last_event_seq
                    {
                        qm.last_event_seq = event.seq;
                    }
                });
                if should_refresh {
                    self.refresh_quartermaster_for_boot(key);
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
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-1".into(),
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
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-2".into(),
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
    fn delayed_cross_host_manual_and_async_updates_are_discarded_after_host_switch() {
        use crate::memory::types::{MemoryDocument, MemoryUpdate};
        use crate::quartermaster::phase2_types::{
            QuartermasterPhase2Update, StagedPackageReviewDto, TapMetaDoc,
        };
        use crate::quartermaster::types::PackageEventDoc;

        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (view(), store)
        });

        harness.with_agent(move |_| {
            let host_a =
                crate::agent_bridge::tests::mock_live_instance("boot-a", "/agent/1", "/agent/1");
            let host_b =
                crate::agent_bridge::tests::mock_live_instance("boot-b", "/agent/2", "/agent/2");
            store.instances.set(vec![host_a, host_b]);
            store.select_instance("boot-a");

            // Bind Quartermaster to Host A and load `github` with manual `SKILL.md`.
            store.refresh_quartermaster_for_boot("boot-a".into());
            let mut pkg_a =
                mk_active_pkg("github", BindingMode::Active, MountAccess::ReadOnly, false);
            pkg_a.manual_paths = vec!["SKILL.md".into()];
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-a".into(),
                packages: vec![pkg_a],
            });

            // Switch Quartermaster to Host B, which ALSO has `github` + `SKILL.md`.
            store.refresh_quartermaster_for_boot("boot-b".into());
            let mut pkg_b =
                mk_active_pkg("github", BindingMode::Active, MountAccess::ReadOnly, false);
            pkg_b.manual_paths = vec!["SKILL.md".into()];
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-b".into(),
                packages: vec![pkg_b],
            });
            store.apply_quartermaster_update(QuartermasterUpdate::ManualLoaded {
                key: "boot-b".into(),
                package_id: "github".into(),
                manual_path: "SKILL.md".into(),
                content: Ok("# Host B github manual".into()),
            });

            // Delayed cross-Host `ManualLoaded` from Host A for the SAME package + manual path
            // must be discarded rather than overwriting Host B's inspector.
            store.apply_quartermaster_update(QuartermasterUpdate::ManualLoaded {
                key: "boot-a".into(),
                package_id: "github".into(),
                manual_path: "SKILL.md".into(),
                content: Ok("# STALE Host A manual".into()),
            });
            store.apply_quartermaster_update(QuartermasterUpdate::ManualLoaded {
                key: "boot-a".into(),
                package_id: "github".into(),
                manual_path: "SKILL.md".into(),
                content: Err("stale Host A manual read error".into()),
            });
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.manual_content.clone()),
                Some("# Host B github manual".into())
            );
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.manual_error.clone()),
                None
            );

            // Delayed cross-Host Quartermaster + Phase 2 replies from Host A must all be dropped.
            store.toast.set(None);
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesError {
                key: "boot-a".into(),
                message: "stale error".into(),
            });
            store.apply_quartermaster_update(QuartermasterUpdate::StagePreview {
                key: "boot-a".into(),
                items: Err("stale stage error".into()),
            });
            store.apply_quartermaster_update(QuartermasterUpdate::OpResult {
                key: "boot-a".into(),
                ok: false,
                message: "stale op toast".into(),
                installed_ids: Vec::new(),
                refresh: false,
            });
            store.apply_quartermaster_update(QuartermasterUpdate::EventReceived {
                key: "boot-a".into(),
                event: PackageEventDoc {
                    seq: 42,
                    ..Default::default()
                },
            });
            store.apply_quartermaster_update(QuartermasterUpdate::Phase2(
                QuartermasterPhase2Update::TapTofuRequired {
                    key: "boot-a".into(),
                    tap_meta: TapMetaDoc {
                        alias: "stale-tap".into(),
                        pending_tofu: true,
                        ..Default::default()
                    },
                },
            ));
            store.apply_quartermaster_update(QuartermasterUpdate::Phase2(
                QuartermasterPhase2Update::StagedReviewReady {
                    key: "boot-a".into(),
                    review: Box::new(StagedPackageReviewDto {
                        staged_id: "stg-stale".into(),
                        package_id: "github".into(),
                        ..Default::default()
                    }),
                    message: "stale review".into(),
                },
            ));
            store.apply_quartermaster_update(QuartermasterUpdate::Phase2(
                QuartermasterPhase2Update::VerifyResult {
                    key: "boot-a".into(),
                    ok: false,
                    message: "stale verify".into(),
                },
            ));
            store.quartermaster.with_untracked(|qm| {
                assert_eq!(qm.bound_boot.as_deref(), Some("boot-b"));
                assert_eq!(qm.error, None);
                assert_eq!(qm.stage_error, None);
                assert_eq!(qm.last_event_seq, 0);
                assert!(qm.phase2.pending_tofu.is_none());
                assert!(qm.phase2.staged_reviews.is_empty());
                assert!(qm.phase2.verify_summary.is_none());
            });
            assert!(store.toast.get_untracked().is_none());

            // Same strict bound_boot isolation for MemoryUpdate across Hosts A and B.
            store.select_instance("boot-b");
            store.refresh_memory_ap();
            store.apply_memory_update(MemoryUpdate::DocumentLoaded {
                key: "boot-b".into(),
                document: MemoryDocument {
                    domain: "default".into(),
                    relative_path: "USER.md".into(),
                    ap_path: "/memory/USER.md".into(),
                    content: "Host B doc".into(),
                    ..Default::default()
                },
            });
            store.apply_memory_update(MemoryUpdate::DocumentLoaded {
                key: "boot-a".into(),
                document: MemoryDocument {
                    domain: "default".into(),
                    relative_path: "USER.md".into(),
                    ap_path: "/memory/USER.md".into(),
                    content: "STALE Host A doc".into(),
                    ..Default::default()
                },
            });
            store.apply_memory_update(MemoryUpdate::DocumentFailed {
                key: "boot-a".into(),
                message: "stale doc fail".into(),
            });
            store.apply_memory_update(MemoryUpdate::LoadFailed {
                key: "boot-a".into(),
                message: "stale load fail".into(),
            });
            store.memory.with_untracked(|m| {
                assert_eq!(m.bound_boot.as_deref(), Some("boot-b"));
                assert_eq!(
                    m.selected.as_ref().map(|d| d.content.as_str()),
                    Some("Host B doc")
                );
                assert_eq!(m.doc_error, None);
                assert_eq!(m.error, None);
            });
        });
    }
}
