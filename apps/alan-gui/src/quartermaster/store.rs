//! Store orchestration for the pure-`aP` Quartermaster (`/mnt/package`) Desktop Tile.

use std::path::PathBuf;

use nsh_core::prelude::*;

use crate::desktop::Target;
use crate::host_runner::ManagedHost;
use crate::state::{Link, Store, spawn_detached};
use crate::worker::Intent;

use super::ap_client::{preview_mcp_json_local, set_host_secret_via_stdin};
use super::inspector::record_effective_at_boot;
use super::types::{
    BindingMode, FacetFilter, InstallSourceTab, MountAccess, QuartermasterIntent, QuartermasterOp,
    QuartermasterUpdate,
};

/// Classification of whether a bound Host shares this workstation's canonical local System/Host Store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalStoreAccess {
    /// Bound Host runs locally at the user's canonical runtime directory (not remote, VM, or isolated).
    CanonicalLocal,
    /// Bound Host is a paired remote proxy Host on another machine.
    RemoteProxy,
    /// Bound Host is an isolated Local VM Workstation, `--isolated` Host, or non-canonical runtime dir.
    IsolatedHost,
    /// No live bound Host is currently attached.
    Unavailable,
}

impl Store {
    /// Returns true if `boot_key` names a currently live attached Host in `self.instances`.
    pub(crate) fn is_live_boot_key(&self, boot_key: &str) -> bool {
        self.instances.with_untracked(|list| {
            list.iter()
                .any(|i| i.key() == boot_key && i.link == Link::Live)
        })
    }

    /// Positive fail-closed check classifying whether `boot_key` shares this workstation's
    /// canonical local System/Host Store (permitting local `alan q set-secret` / `alan memory revert`).
    /// Rejects paired remote proxies, Local VM Workstations, `--isolated`/unknown owner kinds,
    /// and non-canonical runtime directories while allowing canonical local `cli`/`desktop_app`/`headless`.
    pub(crate) fn local_store_access_for_boot(
        &self,
        boot_key: &str,
        track: bool,
    ) -> LocalStoreAccess {
        fn read_sig<T: 'static, R>(sig: Signal<T>, track: bool, f: impl FnOnce(&T) -> R) -> R {
            if track {
                sig.with(f)
            } else {
                sig.with_untracked(f)
            }
        }
        let inst = read_sig(self.instances, track, |list| {
            list.iter().find(|i| i.key() == boot_key).cloned()
        });
        let Some(inst) = inst.filter(|i| i.link == Link::Live) else {
            return LocalStoreAccess::Unavailable;
        };
        let is_remote = inst.candidate.status.owner_kind == "remote_proxy"
            || read_sig(self.remote, track, |r| {
                r.attachment_for_boot(boot_key).is_some()
            });
        if is_remote {
            return LocalStoreAccess::RemoteProxy;
        }
        let is_vm = read_sig(self.workstation, track, |w| {
            w.status.as_ref().is_some_and(|s| {
                s.boot_id.as_deref() == Some(boot_key)
                    || s.endpoint_dir
                        .as_ref()
                        .is_some_and(|ep| crate::state::same_dir(ep, &inst.candidate.runtime_dir))
            })
        });
        let canonical_owner_kind = matches!(
            inst.candidate
                .status
                .owner_kind
                .to_ascii_lowercase()
                .as_str(),
            "cli" | "desktop_app" | "headless"
        );
        if is_vm || !inst.candidate.is_canonical() || !canonical_owner_kind {
            return LocalStoreAccess::IsolatedHost;
        }
        LocalStoreAccess::CanonicalLocal
    }

    /// Returns `true` ONLY when `boot_key` is a live canonical local Host sharing this machine's store.
    #[cfg(test)]
    pub(crate) fn boot_uses_canonical_local_store(&self, boot_key: &str) -> bool {
        self.local_store_access_for_boot(boot_key, false) == LocalStoreAccess::CanonicalLocal
    }

    /// Reactive classification of `Quartermaster`'s currently bound Host store access.
    pub(crate) fn quartermaster_local_store_access(&self) -> LocalStoreAccess {
        let Some(boot_key) = self.quartermaster.with(|qm| qm.bound_boot.clone()) else {
            return LocalStoreAccess::Unavailable;
        };
        self.local_store_access_for_boot(&boot_key, true)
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

    /// Resolves `bound_boot` and fails closed if another Quartermaster mutation (or its follow-up
    /// refresh) is already in flight, preventing overlapping edits against stale captured grants.
    pub(super) fn require_quartermaster_idle_mutation(
        &self,
        offline_toast: &str,
    ) -> Option<String> {
        let key = self.require_quartermaster_bound_boot(offline_toast)?;
        if self.quartermaster.with_untracked(|qm| qm.mutating) {
            return None;
        }
        Some(key)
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
            self.attach_candidate(candidate, false);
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
                Ok(Ok((None, candidate))) => store.attach_candidate(candidate, false),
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
        self.resume_quartermaster_manual_if_needed();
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

    /// Restart `ReadManual` when returning to the Installed Inspector with a selected manual
    /// whose prior in-flight read was cancelled (leaving content, error, and loading all unset).
    pub(crate) fn resume_quartermaster_manual_if_needed(&self) {
        let pending = self.quartermaster.with_untracked(|qm| {
            if qm.phase2.section != super::phase2_types::QuartermasterSection::Installed
                || qm.install_open
                || qm.manual_content.is_some()
                || qm.manual_error.is_some()
                || qm.manual_loading
            {
                return None;
            }
            let pkg_id = qm.selected_id.as_deref()?;
            let manual_path = qm.selected_manual.as_deref()?;
            let pkg = qm.packages.iter().find(|p| p.id == pkg_id)?;
            pkg.manual_paths
                .iter()
                .any(|p| p == manual_path)
                .then(|| (pkg_id.to_string(), manual_path.to_string()))
        });
        if let Some((pkg_id, manual_path)) = pending {
            self.read_quartermaster_manual(pkg_id, manual_path);
        }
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
    /// Quartermaster's currently displayed Host (deduplicated while in flight).
    pub(crate) fn fetch_quartermaster_packages_for_boot_cache(&self, key: String) {
        if !self.is_live_boot_key(&key) {
            return;
        }
        let mut started = false;
        self.quartermaster.update(|qm| {
            started = qm.host_packages_in_flight.insert(key.clone());
        });
        if !started {
            return;
        }
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::FetchHostPackages,
        }));
    }

    /// Purge cached per-Host package entries and first-observed binding snapshots when a Host
    /// disconnects or detaches, and clear in-flight mutation/loading locks if it was displayed.
    pub(crate) fn clear_quartermaster_host_cache(&self, key: &str) {
        self.quartermaster.update(|qm| {
            qm.packages_by_boot.remove(key);
            qm.host_packages_in_flight.remove(key);
            qm.effective_at_boot_by_boot.remove(key);
            if qm.bound_boot.as_deref() == Some(key) {
                qm.mutating = false;
                qm.loading = false;
            }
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
                qm.mutating = false;
                qm.pending_intake_submit = None;
                qm.packages.clear();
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
    /// directly via `/mnt/package/installed/<pkg>/ctl`, preserving existing host & fileserver grants
    /// and failing closed whenever the package's `binding.json` could not be read cleanly.
    pub fn set_quartermaster_binding(
        &self,
        package_id: String,
        mode: BindingMode,
        access: MountAccess,
        allow_network: bool,
    ) {
        let Some(key) = self
            .require_quartermaster_idle_mutation("Connect to an Alan Host before changing grants")
        else {
            return;
        };
        let (binding_err, grants) = self.quartermaster.with_untracked(|qm| {
            let err = qm
                .packages
                .iter()
                .find(|p| p.id == package_id)
                .and_then(|p| p.binding_error.clone());
            (err, qm.preserved_binding_grants(&package_id))
        });
        if let Some(err) = binding_err {
            self.toast.set(Some((
                format!(
                    "Binding status for `{package_id}` is unreadable ({err}) — refresh before editing."
                ),
                false,
            )));
            return;
        }
        self.quartermaster.update(|qm| qm.mutating = true);
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::SetBinding {
                package_id,
                mode,
                access,
                allow_network,
                grants,
            },
        }));
    }

    /// Open the Install / Import sheet in `Quartermaster`.
    pub fn open_quartermaster_install(&self, tab: InstallSourceTab) {
        self.quartermaster.update(|qm| {
            if !qm.install_open || qm.install_tab != tab {
                qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
            }
            qm.phase2.section = super::phase2_types::QuartermasterSection::Installed;
            qm.install_open = true;
            qm.install_tab = tab;
            qm.stage_error = None;
            qm.manual_request_seq = qm.manual_request_seq.wrapping_add(1);
            qm.manual_loading = false;
        });
    }

    /// Close the Install / Import sheet and resume any cancelled manual load in the Inspector.
    pub fn close_quartermaster_install(&self) {
        self.quartermaster.update(|qm| qm.install_open = false);
        self.resume_quartermaster_manual_if_needed();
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
            self.require_quartermaster_idle_mutation("Connect to an Alan Host before installing")
        else {
            return;
        };
        self.quartermaster.update(|qm| {
            qm.mutating = true;
            qm.stage_error = None;
            let submitted_tab = if qm.install_tab == InstallSourceTab::SkillBundle {
                InstallSourceTab::SkillBundle
            } else {
                InstallSourceTab::LocalDir
            };
            qm.pending_intake_submit = Some((submitted_tab, qm.intake_draft_seq));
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
        let Some(key) = self.require_quartermaster_idle_mutation(
            "Connect to an Alan Host before importing mcp.json",
        ) else {
            return;
        };
        self.quartermaster.update(|qm| {
            qm.mutating = true;
            qm.stage_error = None;
            qm.pending_intake_submit = Some((InstallSourceTab::McpJson, qm.intake_draft_seq));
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
            self.require_quartermaster_idle_mutation("Connect to an Alan Host before uninstalling")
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
        match self.local_store_access_for_boot(&boot_key, false) {
            LocalStoreAccess::CanonicalLocal => {}
            LocalStoreAccess::RemoteProxy => {
                self.quartermaster.update(|qm| qm.secret_target_id = None);
                self.toast.set(Some((
                    format!(
                        "Remote Host secrets cannot be written from this machine — run `alan q set-secret {credential_id}` directly on the remote Host."
                    ),
                    false,
                )));
                return;
            }
            LocalStoreAccess::IsolatedHost => {
                self.quartermaster.update(|qm| qm.secret_target_id = None);
                self.toast.set(Some((
                    format!(
                        "Isolated/VM Host secrets cannot be written via the local canonical Host Store — run `alan q set-secret {credential_id}` inside that Host's environment."
                    ),
                    false,
                )));
                return;
            }
            LocalStoreAccess::Unavailable => {
                self.quartermaster.update(|qm| qm.secret_target_id = None);
                return;
            }
        }
        if self.quartermaster.with_untracked(|qm| qm.mutating) {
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
                    qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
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
                    record_effective_at_boot(&mut qm.effective_at_boot_by_boot, &key, &packages);
                    let prev_selected_revision = qm
                        .selected_id
                        .as_deref()
                        .and_then(|id| qm.packages.iter().find(|p| p.id == id))
                        .map(|p| p.manifest.revision.clone());
                    let selected_still_exists = qm
                        .selected_id
                        .as_deref()
                        .is_some_and(|id| packages.iter().any(|p| p.id == id));
                    if !selected_still_exists {
                        qm.selected_id = packages.first().map(|p| p.id.clone());
                        qm.manual_request_seq = qm.manual_request_seq.wrapping_add(1);
                        qm.selected_manual = None;
                        qm.manual_content = None;
                        qm.manual_error = None;
                        qm.manual_loading = false;
                    } else if let Some(sel_id) = qm.selected_id.as_deref()
                        && let Some(new_pkg) = packages.iter().find(|p| p.id == sel_id)
                    {
                        let revision_changed = prev_selected_revision
                            .as_deref()
                            .is_some_and(|prev| prev != new_pkg.manifest.revision.as_str());
                        let selected_manual_missing = qm
                            .selected_manual
                            .as_deref()
                            .is_some_and(|m| !new_pkg.manual_paths.iter().any(|p| p == m));
                        if revision_changed || selected_manual_missing {
                            qm.manual_request_seq = qm.manual_request_seq.wrapping_add(1);
                            qm.manual_content = None;
                            qm.manual_error = None;
                            let next_manual = qm
                                .selected_manual
                                .as_deref()
                                .filter(|m| new_pkg.manual_paths.iter().any(|p| p == m))
                                .map(str::to_string)
                                .or_else(|| new_pkg.manual_paths.first().cloned());
                            qm.selected_manual = next_manual.clone();
                            qm.manual_loading = next_manual.is_some();
                            if let Some(man) = next_manual {
                                auto_read = Some((sel_id.to_string(), man));
                            }
                        }
                    }
                    if auto_read.is_none()
                        && !qm.install_open
                        && qm.phase2.section == super::phase2_types::QuartermasterSection::Installed
                        && let Some(sel_id) = qm.selected_id.clone()
                        && let Some(pkg) = packages.iter().find(|p| p.id == sel_id)
                    {
                        if qm.selected_manual.is_none()
                            && let Some(first_man) = pkg.manual_paths.first().cloned()
                        {
                            qm.selected_manual = Some(first_man.clone());
                            qm.manual_loading = true;
                            auto_read = Some((sel_id, first_man));
                        } else if let Some(sel_man) = qm.selected_manual.clone()
                            && qm.manual_content.is_none()
                            && qm.manual_error.is_none()
                            && !qm.manual_loading
                            && pkg.manual_paths.iter().any(|p| p == &sel_man)
                        {
                            qm.manual_loading = true;
                            auto_read = Some((sel_id, sel_man));
                        }
                    }
                    qm.host_packages_in_flight.remove(&key);
                    qm.packages_by_boot.insert(key, packages.clone());
                    qm.packages = packages;
                });
                if let Some((pkg_id, man_path)) = auto_read {
                    self.read_quartermaster_manual(pkg_id, man_path);
                }
            }
            QuartermasterUpdate::HostPackagesLoaded { key, packages } => {
                let live = self.is_live_boot_key(&key);
                self.quartermaster.update(|qm| {
                    qm.host_packages_in_flight.remove(&key);
                    if live {
                        record_effective_at_boot(
                            &mut qm.effective_at_boot_by_boot,
                            &key,
                            &packages,
                        );
                        qm.packages_by_boot.insert(key, packages);
                    }
                });
            }
            QuartermasterUpdate::HostPackagesFailed { key } => {
                self.quartermaster.update(|qm| {
                    qm.host_packages_in_flight.remove(&key);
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
                let will_refresh = ok && refresh && self.is_live_boot_key(&key);
                self.quartermaster.update(|qm| {
                    // Keep `mutating = true` through the follow-up refresh until `PackagesLoaded`
                    // or `PackagesError` settles so rapid clicks cannot reuse stale captured grants.
                    qm.mutating = will_refresh;
                    let pending_intake = qm.pending_intake_submit.take();
                    if ok && !installed_ids.is_empty() {
                        let intake_unchanged =
                            pending_intake.is_some_and(|(submitted_tab, submitted_seq)| {
                                qm.install_tab == submitted_tab
                                    && qm.intake_draft_seq == submitted_seq
                            });
                        if intake_unchanged {
                            qm.install_open = false;
                            match pending_intake.map(|(tab, _)| tab) {
                                Some(InstallSourceTab::McpJson) => qm.mcp_json_draft.clear(),
                                Some(
                                    InstallSourceTab::LocalDir | InstallSourceTab::SkillBundle,
                                ) => {
                                    qm.install_dir_draft.clear();
                                    qm.install_name_draft.clear();
                                }
                                None => {}
                            }
                            qm.stage_preview.clear();
                            qm.stage_error = None;
                        }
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
                if will_refresh {
                    self.refresh_quartermaster_for_boot(key);
                }
            }
            QuartermasterUpdate::EventReceived { key, event } => {
                let (should_refresh_bound, should_refresh_cache) =
                    self.quartermaster.with_untracked(|qm| {
                        let is_bound = qm.bound_boot.as_deref() == Some(key.as_str());
                        let is_new_event = !is_bound || event.seq > qm.last_event_seq;
                        let refresh_bound =
                            self.quartermaster_open.get_untracked() && is_bound && is_new_event;
                        let refresh_cache = !refresh_bound
                            && is_new_event
                            && qm.packages_by_boot.contains_key(&key);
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
