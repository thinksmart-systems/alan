//! Store orchestration for Phase 2 Quartermaster remote Taps, TOFU verification,
//! `q.lock`, staged Capability Bills, and held upgrade Permission/Manual Diff approvals.

use crate::desktop::Target;
use crate::state::Store;
use crate::worker::Intent;

use super::phase2_types::{QuartermasterPhase2Op, QuartermasterPhase2Update, QuartermasterSection};
use super::types::{QuartermasterIntent, QuartermasterOp};

impl Store {
    /// Switch the active sub-view (`Installed` | `Discover` | `Taps & Lock` | `Reviews`)
    /// inside the singleton `Quartermaster` Desktop Tile.
    pub fn set_quartermaster_section(&self, section: QuartermasterSection) {
        self.quartermaster.update(|qm| {
            qm.phase2.section = section;
            if section != QuartermasterSection::Installed {
                qm.install_open = false;
                qm.manual_request_seq = qm.manual_request_seq.wrapping_add(1);
                qm.manual_loading = false;
            }
        });
        if section == QuartermasterSection::Installed {
            self.resume_quartermaster_manual_if_needed();
        }
    }

    /// Open `Quartermaster` directly on the `Reviews` sub-view, optionally focusing one
    /// staged package or held upgrade by `staged_id`. Preserves an already-bound Host when set
    /// (failing closed if disconnected) rather than silently switching to another focused Host.
    pub fn open_quartermaster_review(&self, staged_id: Option<String>) {
        let bound = self
            .quartermaster
            .with_untracked(|qm| qm.bound_boot.clone());
        if bound.is_some() {
            self.open_bound_quartermaster_review(staged_id);
        } else {
            self.open_quartermaster_review_for_boot(None, staged_id);
        }
    }

    /// Navigate from an in-tile Quartermaster control (e.g. `"Open Full Diff ↗"`) to `Reviews`,
    /// strictly preserving the tile's currently displayed Host (`bound_boot`) and failing closed
    /// if that Host is disconnected rather than rebinding to another focused Host.
    pub fn open_bound_quartermaster_review(&self, staged_id: Option<String>) {
        let Some(key) = self.require_quartermaster_bound_boot(
            "Connect to an Alan Host before opening package reviews.",
        ) else {
            return;
        };
        self.open_quartermaster_review_for_boot(Some(key), staged_id);
    }

    /// Open `Quartermaster` directly on `Reviews`, binding strictly to `boot_key` when provided
    /// (so Yield confirmation cards and in-tile links always inspect the exact originating Host
    /// and fail closed if that Host disconnected).
    pub fn open_quartermaster_review_for_boot(
        &self,
        boot_key: Option<String>,
        staged_id: Option<String>,
    ) {
        if let Some(key) = boot_key {
            if !self.is_live_boot_key(&key) {
                self.toast.set(Some((
                    "The Host for this review is no longer connected — refresh to rebind.".into(),
                    false,
                )));
                return;
            }
            self.desktop.menu.set(None);
            self.quartermaster_open.set(true);
            self.open_tile(Target::Quartermaster, false);
            // Bind/reset the Host BEFORE setting the requested `staged_id`, so first-open and
            // cross-Host transitions preserve the requested review selection when `RemoteStateLoaded` arrives.
            self.refresh_quartermaster_for_boot(key);
        } else {
            self.desktop.menu.set(None);
            self.quartermaster_open.set(true);
            self.open_tile(Target::Quartermaster, false);
            self.refresh_quartermaster();
        }
        self.quartermaster.update(|qm| {
            qm.install_open = false;
            qm.phase2.section = QuartermasterSection::Reviews;
            qm.manual_request_seq = qm.manual_request_seq.wrapping_add(1);
            qm.manual_loading = false;
            if let Some(id) = staged_id {
                qm.phase2.selected_review_id = Some(id);
            }
        });
    }

    /// Dispatch a Phase 2 remote-distribution operation over `/mnt/package` `aP`
    /// strictly against the Host currently displayed by the Quartermaster tile (`bound_boot`).
    fn send_quartermaster_phase2(&self, op: QuartermasterPhase2Op, offline_toast: &str) {
        let Some(key) = self.require_quartermaster_idle_mutation(offline_toast) else {
            return;
        };
        self.quartermaster.update(|qm| qm.mutating = true);
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::Phase2(op),
        }));
    }

    /// Refresh `/mnt/package/{taps,lock,staged}` over `aP` on the tile's bound Host.
    /// Fails closed when the displayed Host disconnected instead of silently switching Hosts.
    pub fn refresh_quartermaster_remote(&self) {
        let Some(key) = self.require_quartermaster_bound_boot(
            "Connect to an Alan Host before refreshing remote Taps and reviews.",
        ) else {
            return;
        };
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::Phase2(QuartermasterPhase2Op::RefreshRemoteState),
        }));
    }

    /// Register a signed Git-backed Tap. Without `confirm_fingerprint`, Package Service
    /// stages the Tap in `pending_tofu` state and returns its root-key fingerprint for review.
    pub fn add_quartermaster_tap(
        &self,
        alias: String,
        url: String,
        confirm_fingerprint: Option<String>,
    ) {
        let alias = alias.trim().to_string();
        let url = url.trim().to_string();
        if alias.is_empty() || url.is_empty() {
            self.toast.set(Some((
                "Provide both a tap alias and Git HTTPS URL.".into(),
                false,
            )));
            return;
        }
        self.send_quartermaster_phase2(
            QuartermasterPhase2Op::TapAdd {
                alias,
                url,
                confirm_fingerprint,
            },
            "Connect to an Alan Host before adding a Tap.",
        );
    }

    /// Explicitly approve a third-party Tap's TOFU root-key fingerprint before trusting its index.
    pub fn approve_quartermaster_tap_tofu(&self, alias: String, expected_fingerprint: String) {
        let alias = alias.trim().to_string();
        let fp = expected_fingerprint.trim().to_string();
        if alias.is_empty() || fp.is_empty() {
            self.toast.set(Some((
                "Tap alias and root fingerprint are required.".into(),
                false,
            )));
            return;
        }
        self.quartermaster.update(|qm| {
            if qm
                .phase2
                .pending_tofu
                .as_ref()
                .is_some_and(|m| m.alias == alias)
            {
                qm.phase2.pending_tofu = None;
            }
        });
        self.send_quartermaster_phase2(
            QuartermasterPhase2Op::ApproveTapTofu {
                alias,
                expected_fingerprint: fp,
            },
            "Connect to an Alan Host before approving Tap trust.",
        );
    }

    /// Sync TUF metadata for one Tap (or all trusted Taps when `alias` is `None`).
    pub fn sync_quartermaster_tap(&self, alias: Option<String>) {
        self.send_quartermaster_phase2(
            QuartermasterPhase2Op::TapSync { alias },
            "Connect to an Alan Host before syncing Taps.",
        );
    }

    /// Remove a third-party Tap by alias.
    pub fn remove_quartermaster_tap(&self, alias: String) {
        self.quartermaster.update(|qm| {
            if qm
                .phase2
                .pending_tofu
                .as_ref()
                .is_some_and(|m| m.alias == alias)
            {
                qm.phase2.pending_tofu = None;
            }
        });
        self.send_quartermaster_phase2(
            QuartermasterPhase2Op::TapRemove { alias },
            "Connect to an Alan Host before removing a Tap.",
        );
    }

    /// Fetch and verify a signed remote package into `/mnt/package/staged/<id>/review.json`
    /// without committing or activating it, surfacing its Capability Bill for review.
    pub fn stage_quartermaster_remote(&self, package_ref: String, requested_by: &str) {
        self.send_quartermaster_phase2(
            QuartermasterPhase2Op::StageRemote {
                package_ref,
                requested_by: requested_by.to_string(),
            },
            "Connect to an Alan Host before staging remote packages.",
        );
    }

    /// Directly commit a verified signed remote package into `Catalog` mode (zero authority).
    pub fn install_quartermaster_remote(
        &self,
        package_ref: String,
        expected_tree_sha256: Option<String>,
    ) {
        self.send_quartermaster_phase2(
            QuartermasterPhase2Op::InstallRemote {
                package_ref,
                expected_tree_sha256,
            },
            "Connect to an Alan Host before installing remote packages.",
        );
    }

    /// Check/apply an upgrade for a remote package; capability expansions hold cleanly for review.
    pub fn upgrade_quartermaster_package(&self, package_ref: String) {
        self.send_quartermaster_phase2(
            QuartermasterPhase2Op::UpgradeRemote { package_ref },
            "Connect to an Alan Host before checking for package upgrades.",
        );
    }

    /// Finds a pending Agent `package_stage_confirmation` Yield on `boot_key` matching `staged_id`.
    pub(crate) fn pending_quartermaster_attention(
        &self,
        boot_key: &str,
        staged_id: &str,
    ) -> Option<crate::state::Attention> {
        nsh_core::prelude::untracked(|| self.attention())
            .into_iter()
            .find(|a| {
                a.key == boot_key
                    && a.request
                        .quartermaster
                        .as_ref()
                        .is_some_and(|m| m.staged_id == staged_id)
            })
    }

    /// If `staged_id` corresponds to an active Agent `package_stage_confirmation` Yield on
    /// `bound_boot`, resolve it by answering that Yield (resuming the paused Agent so
    /// `resolve_package_stage_confirmation` commits/rejects atomically without a duplicate `ctl` write).
    /// Returns `true` when handled (including fail-closed digest mismatch), `false` when no
    /// pending Agent confirmation matches (allowing direct operator `ctl` execution).
    fn try_resolve_agent_staged_confirmation(
        &self,
        boot_key: &str,
        staged_id: &str,
        approve: bool,
        expected_tree_sha256: Option<&str>,
    ) -> bool {
        let Some(attention) = self.pending_quartermaster_attention(boot_key, staged_id) else {
            return false;
        };
        if approve
            && let Some(expected) = expected_tree_sha256.filter(|s| !s.is_empty())
            && let Some(yield_sha) = attention
                .request
                .quartermaster
                .as_ref()
                .and_then(|m| m.tree_sha256.as_deref())
                .filter(|s| !s.is_empty())
            && expected != yield_sha
        {
            self.toast.set(Some((
                "Staged digest mismatch with Agent confirmation — refresh Quartermaster before approving.".into(),
                false,
            )));
            return true;
        }
        let choice = if approve {
            attention
                .request
                .choices()
                .into_iter()
                .find(|c| !crate::model::is_reject(c))
                .unwrap_or_else(|| "approve".to_string())
        } else {
            attention
                .request
                .choices()
                .into_iter()
                .find(|c| crate::model::is_reject(c))
                .unwrap_or_else(|| "reject".to_string())
        };
        if self.respond(&attention, &choice) {
            let msg = if approve {
                format!("Approved Agent-staged `{staged_id}` — resuming Agent")
            } else {
                format!("Rejected Agent-staged `{staged_id}` — notifying Agent")
            };
            self.toast.set(Some((msg, true)));
            true
        } else {
            false
        }
    }

    /// Approve and commit a staged remote package review (pinned to `expected_tree_sha256`).
    /// Answers the originating Agent's pending Yield confirmation when present; otherwise commits
    /// directly via `/mnt/package/ctl` for operator-staged packages.
    pub fn approve_quartermaster_staged(
        &self,
        staged_id: String,
        expected_tree_sha256: Option<String>,
    ) {
        let Some(key) = self.require_quartermaster_bound_boot(
            "Connect to an Alan Host before approving staged packages.",
        ) else {
            return;
        };
        if self.try_resolve_agent_staged_confirmation(
            &key,
            &staged_id,
            true,
            expected_tree_sha256.as_deref(),
        ) {
            return;
        }
        if self.quartermaster.with_untracked(|qm| qm.mutating) {
            return;
        }
        self.quartermaster.update(|qm| qm.mutating = true);
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::Phase2(QuartermasterPhase2Op::ApproveStaged {
                staged_id,
                expected_tree_sha256,
            }),
        }));
    }

    /// Reject and discard a staged remote package review.
    /// Answers the originating Agent's pending Yield confirmation when present; otherwise rejects
    /// directly via `/mnt/package/ctl` for operator-staged packages.
    pub fn reject_quartermaster_staged(&self, staged_id: String) {
        let Some(key) = self.require_quartermaster_bound_boot(
            "Connect to an Alan Host before rejecting staged packages.",
        ) else {
            return;
        };
        if self.try_resolve_agent_staged_confirmation(&key, &staged_id, false, None) {
            return;
        }
        if self.quartermaster.with_untracked(|qm| qm.mutating) {
            return;
        }
        self.quartermaster.update(|qm| qm.mutating = true);
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::Phase2(QuartermasterPhase2Op::RejectStaged { staged_id }),
        }));
    }

    /// Approve a held capability-expanding upgrade via pending Agent Yield (when Agent-staged)
    /// or directly via `/mnt/package/installed/<pkg>/ctl`.
    pub fn approve_quartermaster_upgrade(
        &self,
        package_id: String,
        staged_id: Option<String>,
        expected_tree_sha256: Option<String>,
    ) {
        let Some(key) = self.require_quartermaster_bound_boot(
            "Connect to an Alan Host before approving package upgrades.",
        ) else {
            return;
        };
        if let Some(sid) = staged_id.as_deref()
            && self.try_resolve_agent_staged_confirmation(
                &key,
                sid,
                true,
                expected_tree_sha256.as_deref(),
            )
        {
            return;
        }
        if self.quartermaster.with_untracked(|qm| qm.mutating) {
            return;
        }
        self.quartermaster.update(|qm| qm.mutating = true);
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::Phase2(QuartermasterPhase2Op::ApproveUpgrade {
                package_id,
                staged_id,
                expected_tree_sha256,
            }),
        }));
    }

    /// Reject a held capability-expanding upgrade via pending Agent Yield (when Agent-staged)
    /// or directly via `/mnt/package/installed/<pkg>/ctl`.
    pub fn reject_quartermaster_upgrade(&self, package_id: String, staged_id: Option<String>) {
        let Some(key) = self.require_quartermaster_bound_boot(
            "Connect to an Alan Host before rejecting package upgrades.",
        ) else {
            return;
        };
        if let Some(sid) = staged_id.as_deref()
            && self.try_resolve_agent_staged_confirmation(&key, sid, false, None)
        {
            return;
        }
        if self.quartermaster.with_untracked(|qm| qm.mutating) {
            return;
        }
        self.quartermaster.update(|qm| qm.mutating = true);
        self.send(Intent::Quartermaster(QuartermasterIntent {
            key,
            op: QuartermasterOp::Phase2(QuartermasterPhase2Op::RejectUpgrade {
                package_id,
                staged_id,
            }),
        }));
    }

    /// Verify all installed packages against `/mnt/package/lock` (`q.lock`) digests.
    pub fn verify_quartermaster_lock(&self) {
        self.send_quartermaster_phase2(
            QuartermasterPhase2Op::VerifyLocked,
            "Connect to an Alan Host before verifying q.lock.",
        );
    }

    /// Synchronize installed packages deterministically from `q.lock` (`sync_locked`).
    pub fn sync_quartermaster_locked(&self) {
        self.send_quartermaster_phase2(
            QuartermasterPhase2Op::SyncLocked,
            "Connect to an Alan Host before syncing from q.lock.",
        );
    }

    /// Apply a Phase 2 worker update on the UI thread (ignoring stale updates from a prior Host).
    pub(super) fn apply_quartermaster_phase2_update(&self, update: QuartermasterPhase2Update) {
        match update {
            QuartermasterPhase2Update::RemoteStateLoaded {
                key,
                taps,
                lock_doc,
                staged_reviews,
            } => {
                self.quartermaster.update(|qm| {
                    if qm.bound_boot.as_deref() != Some(key.as_str()) {
                        return;
                    }
                    if let Some(pending) = &qm.phase2.pending_tofu
                        && taps.iter().any(|t| {
                            t.alias == pending.alias && t.meta.trusted && !t.meta.pending_tofu
                        })
                    {
                        qm.phase2.pending_tofu = None;
                    }
                    let keep_sel = qm
                        .phase2
                        .selected_review_id
                        .as_deref()
                        .is_some_and(|id| staged_reviews.iter().any(|r| r.staged_id == id));
                    if !keep_sel {
                        qm.phase2.selected_review_id =
                            staged_reviews.first().map(|r| r.staged_id.clone());
                    }
                    qm.phase2.taps = taps;
                    qm.phase2.lock_doc = lock_doc;
                    qm.phase2.staged_reviews = staged_reviews;
                });
            }
            QuartermasterPhase2Update::TapTofuRequired { key, tap_meta } => {
                self.quartermaster.update(|qm| {
                    if qm.bound_boot.as_deref() != Some(key.as_str()) {
                        return;
                    }
                    qm.mutating = false;
                    qm.phase2.pending_tofu = Some(tap_meta);
                    qm.phase2.section = QuartermasterSection::Taps;
                });
            }
            QuartermasterPhase2Update::StagedReviewReady {
                key,
                review,
                message,
            } => {
                let matches_bound = self
                    .quartermaster
                    .with_untracked(|qm| qm.bound_boot.as_deref() == Some(key.as_str()));
                if !matches_bound {
                    return;
                }
                let staged_id = review.staged_id.clone();
                self.quartermaster.update(|qm| {
                    qm.mutating = false;
                    qm.phase2
                        .staged_reviews
                        .retain(|existing| existing.staged_id != staged_id);
                    qm.phase2.staged_reviews.insert(0, *review);
                    qm.phase2.selected_review_id = Some(staged_id);
                    qm.phase2.section = QuartermasterSection::Reviews;
                });
                self.toast.set(Some((message, true)));
            }
            QuartermasterPhase2Update::VerifyResult { key, ok, message } => {
                let matches_bound = self
                    .quartermaster
                    .with_untracked(|qm| qm.bound_boot.as_deref() == Some(key.as_str()));
                if !matches_bound {
                    return;
                }
                self.quartermaster.update(|qm| {
                    qm.mutating = false;
                    qm.phase2.verify_summary = Some((ok, message.clone()));
                });
                self.toast.set(Some((message, ok)));
            }
        }
    }
}

#[cfg(test)]
mod review_selection_tests {
    use nsh_core::prelude::*;

    use super::*;
    use crate::quartermaster::phase2_types::StagedPackageReviewDto;

    fn mk_review(staged_id: &str, pkg: &str) -> StagedPackageReviewDto {
        StagedPackageReviewDto {
            staged_id: staged_id.into(),
            kind: "install".into(),
            package_id: pkg.into(),
            requested_by: "agent".into(),
            ..Default::default()
        }
    }

    #[test]
    fn open_quartermaster_review_preserves_requested_staged_id_on_first_open_and_host_switch() {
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

            // 1. First-open (Quartermaster previously unbound): request 2nd staged review directly.
            store.open_quartermaster_review_for_boot(Some("boot-a".into()), Some("stg-a2".into()));
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.phase2.selected_review_id.clone()),
                Some("stg-a2".into())
            );
            store.apply_quartermaster_phase2_update(QuartermasterPhase2Update::RemoteStateLoaded {
                key: "boot-a".into(),
                taps: Vec::new(),
                lock_doc: None,
                staged_reviews: vec![mk_review("stg-a1", "pkg1"), mk_review("stg-a2", "pkg2")],
            });
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.phase2.selected_review_id.clone()),
                Some("stg-a2".into()),
                "RemoteStateLoaded must preserve requested 2nd review on first open"
            );

            // 2. Cross-Host jump (currently bound to Host A -> open review on Host B): request 2nd review.
            store.open_quartermaster_review_for_boot(Some("boot-b".into()), Some("stg-b2".into()));
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.bound_boot.clone()),
                Some("boot-b".into())
            );
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.phase2.selected_review_id.clone()),
                Some("stg-b2".into())
            );
            store.apply_quartermaster_phase2_update(QuartermasterPhase2Update::RemoteStateLoaded {
                key: "boot-b".into(),
                taps: Vec::new(),
                lock_doc: None,
                staged_reviews: vec![mk_review("stg-b1", "pkg3"), mk_review("stg-b2", "pkg4")],
            });
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.phase2.selected_review_id.clone()),
                Some("stg-b2".into()),
                "RemoteStateLoaded must preserve requested 2nd review after cross-Host rebind"
            );
        });
    }

    #[test]
    fn remote_host_secret_save_is_rejected_fail_closed_without_running_local_cli() {
        use crate::quartermaster::types::{
            BindingMode, InstalledPackageView, MountAccess, PackageBindingDoc, PackageManifestDoc,
            QuartermasterUpdate, SecretReadinessDto,
        };

        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (super::super::inspector::render_inspector(store), store)
        });

        harness.with_agent(move |_| {
            let mut remote = crate::agent_bridge::tests::mock_live_instance(
                "boot-remote-qm",
                "/agent/1",
                "/agent/1",
            );
            remote.candidate.status.owner_kind = "remote_proxy".into();
            store.instances.set(vec![remote]);
            store.select_instance("boot-remote-qm");
            store.refresh_quartermaster();

            assert!(!store.boot_uses_canonical_local_store("boot-remote-qm"));
            assert_eq!(
                store.quartermaster_local_store_access(),
                crate::quartermaster::store::LocalStoreAccess::RemoteProxy
            );

            let list_seq = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            let mut pkg = InstalledPackageView {
                id: "github".into(),
                manifest: PackageManifestDoc {
                    id: "github".into(),
                    ..Default::default()
                },
                binding: PackageBindingDoc {
                    package_id: "github".into(),
                    mode: BindingMode::Active,
                    access: MountAccess::ReadOnly,
                    ..Default::default()
                },
                ..Default::default()
            };
            pkg.status.secrets = vec![SecretReadinessDto {
                credential_id: "github-token".into(),
                env: "GITHUB_TOKEN".into(),
                kind: "token".into(),
                present: false,
            }];
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-remote-qm".into(),
                request_seq: list_seq,
                packages: vec![pkg],
            });
            store.quartermaster.update(|qm| {
                qm.secret_target_id = Some("github-token".into());
                qm.secret_draft = "ghp_should_be_wiped_immediately".into();
            });

            store.save_quartermaster_secret(
                "github-token".into(),
                "ghp_should_never_write_local".into(),
            );
            store.quartermaster.with_untracked(|qm| {
                assert!(
                    !qm.mutating,
                    "remote secret reject must not spawn local CLI"
                );
                assert!(qm.secret_draft.is_empty(), "secret draft must be wiped");
                assert_eq!(qm.secret_target_id, None);
            });
            assert!(
                store
                    .toast
                    .get_untracked()
                    .is_some_and(|(msg, ok)| !ok && msg.contains("Remote Host secrets")),
                "expected fail-closed remote-Host secret rejection toast"
            );
        });
        harness.flush_tasks();
    }

    #[test]
    fn out_of_order_quartermaster_manual_and_packages_updates_are_discarded() {
        use crate::quartermaster::types::{
            BindingMode, InstalledPackageView, MountAccess, PackageBindingDoc, PackageManifestDoc,
            QuartermasterUpdate,
        };

        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (view(), store)
        });

        harness.with_agent(move |_| {
            let host = crate::agent_bridge::tests::mock_live_instance(
                "boot-seq-qm",
                "/agent/1",
                "/agent/1",
            );
            store.instances.set(vec![host]);
            store.select_instance("boot-seq-qm");

            // 1. Out-of-order `PackagesLoaded` on the same Host: older seq=1 arriving after seq=2 is dropped.
            store.refresh_quartermaster();
            let list_seq_1 = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            store.refresh_quartermaster();
            let list_seq_2 = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            assert!(list_seq_2 > list_seq_1);

            let mk_pkg = |id: &str, rev: &str| InstalledPackageView {
                id: id.into(),
                manifest: PackageManifestDoc {
                    id: id.into(),
                    revision: rev.into(),
                    ..Default::default()
                },
                binding: PackageBindingDoc {
                    package_id: id.into(),
                    mode: BindingMode::Active,
                    access: MountAccess::ReadOnly,
                    ..Default::default()
                },
                manual_paths: vec!["A.md".into(), "B.md".into()],
                ..Default::default()
            };
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-seq-qm".into(),
                request_seq: list_seq_2,
                packages: vec![mk_pkg("github", "rev-new")],
            });
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-seq-qm".into(),
                request_seq: list_seq_1,
                packages: vec![mk_pkg("github", "rev-stale")],
            });
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesError {
                key: "boot-seq-qm".into(),
                request_seq: list_seq_1,
                message: "stale list failure".into(),
            });
            store.quartermaster.with_untracked(|qm| {
                assert_eq!(qm.packages.len(), 1);
                assert_eq!(qm.packages[0].manifest.revision, "rev-new");
                assert_eq!(qm.error, None);
            });

            // 2. Out-of-order `ManualLoaded`: request A -> request B -> request A again -> delayed seq_a1 discarded.
            store.read_quartermaster_manual("github".into(), "A.md".into());
            let man_seq_a1 = store
                .quartermaster
                .with_untracked(|qm| qm.manual_request_seq);
            store.read_quartermaster_manual("github".into(), "B.md".into());
            let man_seq_b = store
                .quartermaster
                .with_untracked(|qm| qm.manual_request_seq);
            store.read_quartermaster_manual("github".into(), "A.md".into());
            let man_seq_a2 = store
                .quartermaster
                .with_untracked(|qm| qm.manual_request_seq);

            store.apply_quartermaster_update(QuartermasterUpdate::ManualLoaded {
                key: "boot-seq-qm".into(),
                request_seq: man_seq_a2,
                package_id: "github".into(),
                manual_path: "A.md".into(),
                content: Ok("# Fresh A".into()),
            });
            // Delayed first A.md read (same package + same manual path, older seq!) must be dropped.
            store.apply_quartermaster_update(QuartermasterUpdate::ManualLoaded {
                key: "boot-seq-qm".into(),
                request_seq: man_seq_a1,
                package_id: "github".into(),
                manual_path: "A.md".into(),
                content: Ok("# Stale A".into()),
            });
            store.apply_quartermaster_update(QuartermasterUpdate::ManualLoaded {
                key: "boot-seq-qm".into(),
                request_seq: man_seq_b,
                package_id: "github".into(),
                manual_path: "B.md".into(),
                content: Ok("# Stale B".into()),
            });
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.manual_content.clone()),
                Some("# Fresh A".into())
            );

            // 3. Closing Quartermaster invalidates in-flight manual load.
            store.read_quartermaster_manual("github".into(), "B.md".into());
            let man_seq_before_close = store
                .quartermaster
                .with_untracked(|qm| qm.manual_request_seq);
            store.close_quartermaster();
            store.apply_quartermaster_update(QuartermasterUpdate::ManualLoaded {
                key: "boot-seq-qm".into(),
                request_seq: man_seq_before_close,
                package_id: "github".into(),
                manual_path: "B.md".into(),
                content: Ok("# Late B after close".into()),
            });
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.manual_content.clone()),
                Some("# Fresh A".into())
            );
        });
    }

    #[test]
    fn in_tile_open_full_diff_and_actions_preserve_displayed_host_and_fail_closed_on_disconnect() {
        use crate::state::Link;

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

            // Bind Quartermaster & Memory to Host A, then focus an Agent on Host B.
            store.open_quartermaster();
            store.open_memory();
            while rx.try_recv().is_ok() {}
            store.select_instance("boot-b");
            assert_eq!(store.focus.get_untracked().as_deref(), Some("boot-b"));

            // 1. Clicking "Open Full Diff ↗" on Host A's held upgrade while Host B is focused
            //    must keep Host A bound and select Host A's staged review.
            store.open_bound_quartermaster_review(Some("stg-upg-a".into()));
            store.quartermaster.with_untracked(|qm| {
                assert_eq!(qm.bound_boot.as_deref(), Some("boot-a"));
                assert_eq!(qm.phase2.section, QuartermasterSection::Reviews);
                assert_eq!(qm.phase2.selected_review_id.as_deref(), Some("stg-upg-a"));
            });
            // Header Refresh + Namespace jump + Memory search submit while live all stay on Host A.
            store.refresh_quartermaster_preserving_live_bound();
            store.jump_to_namespace_mount("/mnt/github");
            store.refresh_memory_preserving_live_bound();
            store.refresh_bound_memory_ap();

            let mut keys = Vec::new();
            while let Ok(intent) = rx.try_recv() {
                match intent {
                    Intent::Quartermaster(qm) => keys.push(qm.key),
                    Intent::Memory(mem) => keys.push(mem.key),
                    Intent::Namespace { key, .. } => keys.push(key),
                    _ => {}
                }
            }
            assert_eq!(keys.len(), 5, "expected 5 Host-A intents, got {keys:?}");
            assert!(
                keys.iter().all(|k| k == "boot-a"),
                "in-tile actions must stay bound to live Host A, never focused Host B: {keys:?}"
            );

            // 2. Disconnect Host A while Host B stays live -> every in-tile action fails closed!
            store.instances.update(|list| {
                if let Some(a) = list.iter_mut().find(|i| i.key() == "boot-a") {
                    a.link = Link::Lost("disconnected".into());
                }
            });
            store.quartermaster.update(|qm| {
                qm.phase2.section = QuartermasterSection::Installed;
                qm.phase2.selected_review_id = None;
            });
            store.open_bound_quartermaster_review(Some("stg-upg-a".into()));
            store.open_quartermaster_review_for_boot(
                Some("boot-a".into()),
                Some("stg-upg-a".into()),
            );
            store.jump_to_namespace_mount("/mnt/github");
            store.refresh_quartermaster_remote();
            store.set_memory_domain("personal".into());
            store.set_memory_query("release".into());
            store.refresh_bound_memory_ap();

            assert!(
                rx.try_recv().is_err(),
                "disconnected bound Host must fail closed with zero intents to Host B"
            );
            store.quartermaster.with_untracked(|qm| {
                assert_eq!(qm.bound_boot.as_deref(), Some("boot-a"));
                assert_eq!(qm.phase2.section, QuartermasterSection::Installed);
                assert_eq!(qm.phase2.selected_review_id, None);
            });
            assert_eq!(
                store.memory.with_untracked(|m| m.bound_boot.clone()),
                Some("boot-a".into())
            );

            // 3. Explicit header Refresh after disconnect rebinds cleanly to live Host B.
            store.refresh_quartermaster_preserving_live_bound();
            store.refresh_memory_preserving_live_bound();
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.bound_boot.clone()),
                Some("boot-b".into())
            );
            assert_eq!(
                store.memory.with_untracked(|m| m.bound_boot.clone()),
                Some("boot-b".into())
            );
        });
    }
}
