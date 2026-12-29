//! Unified `Installed` package list with facet filter chips and risk/binding badges.

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::{AgentChoice, SelectParts, use_part};

use crate::agent_bridge::ids;
use crate::components::*;
use crate::state::Store;

use super::types::{BindingMode, FacetFilter, InstalledPackageView};

pub(super) fn render_list(store: Store) -> View {
    let filter_parts = use_part::<SelectParts>(ids::QUARTERMASTER_FILTER);
    let filtered = computed(move || store.quartermaster.with(|qm| qm.filtered_packages()));

    let mut chips = row().flex_wrap().gap(px(4.0));
    for facet in FacetFilter::ALL {
        let filter_parts = filter_parts.clone();
        let active = move || store.quartermaster.with(|qm| qm.filter == facet);
        let chip = view()
            .h(px(24.0))
            .px(px(8.0))
            .rounded(px(R_SM))
            .flex()
            .items_center()
            .cursor_pointer()
            .border_1()
            .border_color(move || {
                if active() {
                    ink::accent_border()
                } else {
                    ink::line()
                }
            })
            .bg(move || {
                if active() {
                    ink::accent_wash()
                } else {
                    ink::card()
                }
            })
            .child(
                text(facet.label())
                    .text_size(px(ts::CAPTION))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || {
                        if active() {
                            ink::accent()
                        } else {
                            ink::muted()
                        }
                    }),
            )
            .on_press(move || {
                if let Some(parts) = &filter_parts {
                    let _ = parts.select(facet.to_wire());
                } else {
                    store.set_quartermaster_filter(facet);
                }
            });
        chips = chips.child(chip);
    }

    let search_bar = view()
        .w_full()
        .h(px(28.0))
        .px(px(8.0))
        .rounded(px(R_SM))
        .border_1()
        .border_color(ink::line_strong)
        .bg(ink::well)
        .flex()
        .items_center()
        .child(
            input()
                .w_full()
                .text_size(px(ts::SMALL))
                .text_color(ink::text)
                .placeholder("Filter installed packages…")
                .value(move || store.quartermaster.with(|qm| qm.search_query.clone()))
                .on_change(move |v: &str| {
                    store
                        .quartermaster
                        .update(|qm| qm.search_query = v.to_string());
                }),
        );

    let list_body = scroll().flex_1().min_h(px(0.0)).child(
        column()
            .gap(px(2.0))
            .p(px(8.0))
            .child(when(
                move || {
                    store
                        .quartermaster
                        .with(|qm| qm.loading && qm.packages.is_empty())
                },
                || view().p(px(12.0)).child(small("Reading /mnt/package…")),
            ))
            .child(when(
                move || {
                    store
                        .quartermaster
                        .with(|qm| !qm.loading && qm.error.is_none())
                        && filtered.with(Vec::is_empty)
                },
                move || {
                    view().p(px(12.0)).child(small(move || {
                        if store.quartermaster.with(|qm| qm.packages.is_empty()) {
                            "No packages installed in /mnt/package yet."
                        } else {
                            "No packages match the current facet or search filter."
                        }
                    }))
                },
            ))
            .child(each(
                move || filtered.get(),
                |pkg: &InstalledPackageView| {
                    (
                        pkg.id.clone(),
                        pkg.manifest.revision.clone(),
                        pkg.effective_binding_mode(),
                        pkg.binding.access,
                        pkg.binding.allow_network,
                        pkg.binding_error.clone(),
                        pkg.has_unpinned_runner(),
                        pkg.missing_secret_count(),
                        pkg.status.upgrade_held,
                    )
                },
                move |pkg_sig, _| {
                    let pkg = pkg_sig.get();
                    let id_click = pkg.id.clone();
                    let id_sel = pkg.id.clone();
                    let selected = move || {
                        store.quartermaster.with(|qm| {
                            !qm.install_open && qm.selected_id.as_deref() == Some(id_sel.as_str())
                        })
                    };
                    let mut badges = row().flex_wrap().gap(px(4.0));
                    for label in pkg.facet_display_labels() {
                        badges = badges.child(tag_toned(label, ink::muted, ink::select));
                    }
                    if pkg.has_unpinned_runner() {
                        badges =
                            badges.child(tag_toned("unpinned_runner", ink::wait, ink::warn_wash));
                    }
                    if pkg.status.upgrade_held {
                        badges = badges.child(tag_toned("Upgrade held", ink::wait, ink::warn_wash));
                    }
                    if store
                        .quartermaster
                        .with_untracked(|qm| qm.has_pending_restart(&pkg))
                    {
                        badges =
                            badges.child(tag_toned("Restart to apply", ink::wait, ink::warn_wash));
                    }
                    let missing = pkg.missing_secret_count();
                    if missing > 0 {
                        badges = badges.child(tag_toned(
                            format!("{missing} secret missing"),
                            ink::wait,
                            ink::warn_wash,
                        ));
                    }

                    list_row(selected, move || {
                        store.select_quartermaster_package(id_click.clone());
                    })
                    .px(px(10.0))
                    .py(px(8.0))
                    .gap(px(4.0))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                body(pkg.id.clone())
                                    .font_weight(FontWeight::MEDIUM)
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate(),
                            )
                            .child(binding_pill(&pkg)),
                    )
                    .child(small(pkg.summary_line()).truncate())
                    .child(badges)
                },
            )),
    );

    column()
        .w(px(284.0))
        .h_full()
        .flex_shrink_0()
        .gap(px(0.0))
        .bg(ink::sidebar)
        .child(
            column()
                .p(px(10.0))
                .gap(px(8.0))
                .child(search_bar)
                .child(chips),
        )
        .child(divider_h())
        .child(list_body)
}

pub(super) fn binding_pill(pkg: &InstalledPackageView) -> View {
    let mode_tag = if !pkg.binding_known() {
        tag_toned("Unknown", ink::wait, ink::warn_wash)
    } else {
        match pkg.effective_binding_mode() {
            BindingMode::Active => tag_toned("Active", ink::run, ink::run_wash),
            BindingMode::Manuals => tag_toned("Manuals", ink::accent, ink::accent_wash),
            BindingMode::Catalog => tag_toned("Catalog", ink::muted, ink::select),
        }
    };
    if pkg.is_preinstalled() {
        row()
            .gap(px(4.0))
            .child(tag_toned("built-in", ink::muted, ink::select))
            .child(mode_tag)
    } else {
        mode_tag
    }
}

#[cfg(test)]
mod composer_cache_tests {
    use super::*;
    use crate::quartermaster::types::{
        MountAccess, PackageBindingDoc, PackageManifestDoc, QuartermasterOp, QuartermasterUpdate,
    };
    use crate::worker::Intent;

    fn mk_pkg(id: &str, manual: &str) -> InstalledPackageView {
        InstalledPackageView {
            id: id.into(),
            manifest: PackageManifestDoc {
                id: id.into(),
                revision: "rev-1".into(),
                ..Default::default()
            },
            binding: PackageBindingDoc {
                package_id: id.into(),
                mode: BindingMode::Active,
                access: MountAccess::ReadOnly,
                ..Default::default()
            },
            manual_paths: vec![manual.into()],
            ..Default::default()
        }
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

            store.open_quartermaster();
            let seq_a = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-a".into(),
                request_seq: seq_a,
                packages: vec![mk_pkg("alpha-pkg", "alpha/SKILL.md")],
            });
            while rx.try_recv().is_ok() {}

            let hits_a = crate::canvas::composer::slash_popover_items(store, "/alp");
            assert_eq!(hits_a.len(), 1);
            assert_eq!(hits_a[0].0, "/alpha");

            store.select_instance("boot-b");
            assert!(
                crate::canvas::composer::slash_popover_items(store, "/alp").is_empty(),
                "Host A manuals must never appear in Host B's composer"
            );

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
                Some("boot-a".into())
            );

            store.apply_quartermaster_update(QuartermasterUpdate::HostPackagesLoaded {
                key: "boot-b".into(),
                packages: vec![mk_pkg("beta-pkg", "beta/SKILL.md")],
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

    #[test]
    fn local_vm_and_isolated_hosts_fail_closed_while_canonical_local_hosts_pass() {
        use crate::quartermaster::store::LocalStoreAccess;

        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (view(), store)
        });

        harness.with_agent(move |_| {
            // 1. Local VM Workstation: isolated `runtime_dir` + `headless` owner_kind (BOTH without
            //    and with `workstation.status` populated) MUST classify as `IsolatedHost` and fail closed.
            let mut vm = crate::agent_bridge::tests::mock_live_instance(
                "boot-vm-isolated",
                "/agent/1",
                "/agent/1",
            );
            vm.candidate.runtime_dir = std::path::PathBuf::from("/tmp/alan-vm-501-dev");
            vm.candidate.status.owner_kind = "headless".into();
            store.instances.set(vec![vm.clone()]);
            store.select_instance("boot-vm-isolated");
            store.refresh_quartermaster();
            store.refresh_memory_ap();

            // Without `workstation.status` populated yet:
            assert!(!store.boot_uses_canonical_local_store("boot-vm-isolated"));
            assert_eq!(
                store.quartermaster_local_store_access(),
                LocalStoreAccess::IsolatedHost
            );
            assert_eq!(
                store.memory_local_store_access(),
                LocalStoreAccess::IsolatedHost
            );

            // With `workstation.status` populated:
            store.workstation.update(|w| {
                w.status = Some(crate::workstation::WorkstationStatusReport {
                    boot_id: Some("boot-vm-isolated".into()),
                    endpoint_dir: Some(vm.candidate.runtime_dir.clone()),
                    ..Default::default()
                });
            });
            assert!(!store.boot_uses_canonical_local_store("boot-vm-isolated"));
            assert_eq!(
                store.quartermaster_local_store_access(),
                LocalStoreAccess::IsolatedHost
            );
            assert_eq!(
                store.memory_local_store_access(),
                LocalStoreAccess::IsolatedHost
            );

            // Quartermaster secret save MUST fail closed without running local CLI and wipe draft.
            store.quartermaster.update(|qm| {
                qm.secret_target_id = Some("github-token".into());
                qm.secret_draft = "ghp_vm_secret".into();
            });
            store.save_quartermaster_secret("github-token".into(), "ghp_vm_secret".into());
            store.quartermaster.with_untracked(|qm| {
                assert!(!qm.mutating);
                assert!(qm.secret_draft.is_empty());
                assert_eq!(qm.secret_target_id, None);
            });
            assert!(
                store
                    .toast
                    .get_untracked()
                    .is_some_and(|(msg, ok)| !ok && msg.contains("Isolated/VM Host secrets")),
                "expected Isolated/VM Host secret fail-closed toast"
            );

            // Memory revert MUST fail closed without running local CLI.
            store.toast.set(None);
            store.revert_memory("default".into(), "USER.md".into());
            assert!(!store.cli_busy.get_untracked());
            assert!(
                store
                    .toast
                    .get_untracked()
                    .is_some_and(|(msg, ok)| !ok && msg.contains("Isolated/VM Host memory")),
                "expected Isolated/VM Host memory revert fail-closed toast"
            );

            // 2. Explicit `owner_kind = "isolated"` (and unknown owner_kind) fail closed even at canonical dir.
            if let Some(canon_dir) = crate::discovery::canonical_runtime_dir() {
                let mut isolated_canon = crate::agent_bridge::tests::mock_live_instance(
                    "boot-isolated-owner",
                    "/agent/2",
                    "/agent/2",
                );
                isolated_canon.candidate.runtime_dir = canon_dir.clone();
                isolated_canon.candidate.status.owner_kind = "isolated".into();

                // 3. Canonical local `alan host serve` (`owner_kind = "headless"` at canonical dir, not VM)
                //    and `desktop_app` ARE permitted (`CanonicalLocal`).
                let mut host_serve = crate::agent_bridge::tests::mock_live_instance(
                    "boot-canonical-headless",
                    "/agent/3",
                    "/agent/3",
                );
                host_serve.candidate.runtime_dir = canon_dir.clone();
                host_serve.candidate.status.owner_kind = "headless".into();

                let mut desktop = crate::agent_bridge::tests::mock_live_instance(
                    "boot-canonical-desktop",
                    "/agent/4",
                    "/agent/4",
                );
                desktop.candidate.runtime_dir = canon_dir;
                desktop.candidate.status.owner_kind = "desktop_app".into();

                store
                    .instances
                    .update(|list| list.extend([isolated_canon, host_serve, desktop]));
                assert!(!store.boot_uses_canonical_local_store("boot-isolated-owner"));
                assert_eq!(
                    store.local_store_access_for_boot("boot-isolated-owner", false),
                    LocalStoreAccess::IsolatedHost
                );
                assert!(store.boot_uses_canonical_local_store("boot-canonical-headless"));
                assert!(store.boot_uses_canonical_local_store("boot-canonical-desktop"));
            }
        });
    }

    #[test]
    fn package_revision_change_invalidates_stale_manual_and_reloads_new_revision() {
        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (view(), store)
        });

        harness.with_agent(move |_| {
            let mut rx = store.record_intents();
            let host =
                crate::agent_bridge::tests::mock_live_instance("boot-rev", "/agent/1", "/agent/1");
            store.instances.set(vec![host]);
            store.select_instance("boot-rev");
            store.open_quartermaster();

            let seq1 = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            let pkg_v1 = mk_pkg("github", "SKILL.md");
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-rev".into(),
                request_seq: seq1,
                packages: vec![pkg_v1],
            });
            let man_seq_v1 = store
                .quartermaster
                .with_untracked(|qm| qm.manual_request_seq);
            store.apply_quartermaster_update(QuartermasterUpdate::ManualLoaded {
                key: "boot-rev".into(),
                request_seq: man_seq_v1,
                package_id: "github".into(),
                manual_path: "SKILL.md".into(),
                content: Ok("# Old rev-1 manual".into()),
            });
            while rx.try_recv().is_ok() {}
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.manual_content.clone()),
                Some("# Old rev-1 manual".into())
            );

            // Upgrade changes `manifest.revision` from `rev-1` -> `rev-2` (even with empty `installed_ids`).
            store.refresh_quartermaster_for_boot("boot-rev".into());
            while rx.try_recv().is_ok() {}
            let seq2 = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            let mut pkg_v2 = mk_pkg("github", "SKILL.md");
            pkg_v2.manifest.revision = "rev-2".into();
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-rev".into(),
                request_seq: seq2,
                packages: vec![pkg_v2],
            });

            // Stale `rev-1` manual content MUST be cleared and a fresh `ReadManual` dispatched.
            store.quartermaster.with_untracked(|qm| {
                assert_eq!(qm.manual_content, None);
                assert!(qm.manual_loading);
                assert!(qm.manual_request_seq > man_seq_v1);
            });
            match rx.try_recv().expect("expected fresh ReadManual for rev-2") {
                Intent::Quartermaster(qm) => match qm.op {
                    QuartermasterOp::ReadManual {
                        request_seq,
                        package_id,
                        manual_path,
                    } => {
                        assert!(request_seq > man_seq_v1);
                        assert_eq!(package_id, "github");
                        assert_eq!(manual_path, "SKILL.md");
                    }
                    other => panic!("expected ReadManual, got {other:?}"),
                },
                other => panic!("expected Quartermaster intent, got {other:?}"),
            }

            // A late `rev-1` ManualLoaded with the old seq is dropped cleanly.
            store.apply_quartermaster_update(QuartermasterUpdate::ManualLoaded {
                key: "boot-rev".into(),
                request_seq: man_seq_v1,
                package_id: "github".into(),
                manual_path: "SKILL.md".into(),
                content: Ok("# Stale rev-1 delayed reply".into()),
            });
            assert_eq!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.manual_content.clone()),
                None
            );
        });
    }

    #[test]
    fn intake_draft_edited_or_tab_switched_while_install_pending_survives_op_result() {
        use crate::quartermaster::types::InstallSourceTab;

        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (view(), store)
        });

        harness.with_agent(move |_| {
            let host = crate::agent_bridge::tests::mock_live_instance(
                "boot-intake",
                "/agent/1",
                "/agent/1",
            );
            store.instances.set(vec![host]);
            store.select_instance("boot-intake");
            store.open_quartermaster();
            store.open_quartermaster_install(InstallSourceTab::McpJson);

            // 1. Submit MCP JSON import, then edit draft BEFORE OpResult arrives -> draft + sheet survive!
            store.quartermaster.update(|qm| {
                qm.mcp_json_draft = r#"{"mcpServers":{"first":{}}}"#.into();
                qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
            });
            store.import_quartermaster_mcp_json(r#"{"mcpServers":{"first":{}}}"#.into(), false);
            store.quartermaster.update(|qm| {
                qm.mcp_json_draft = r#"{"mcpServers":{"second":{}}}"#.into();
                qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
            });
            store.apply_quartermaster_update(QuartermasterUpdate::OpResult {
                key: "boot-intake".into(),
                ok: true,
                message: "Imported first".into(),
                installed_ids: vec!["first".into()],
                refresh: false,
            });
            store.quartermaster.with_untracked(|qm| {
                assert!(
                    qm.install_open,
                    "edited intake sheet must stay open after prior import completes"
                );
                assert_eq!(qm.mcp_json_draft, r#"{"mcpServers":{"second":{}}}"#);
            });

            // 2. Submit MCP JSON import, then switch tab to LocalDir while pending -> tab + draft survive!
            store.import_quartermaster_mcp_json(r#"{"mcpServers":{"second":{}}}"#.into(), false);
            store.quartermaster.update(|qm| {
                qm.install_tab = InstallSourceTab::LocalDir;
                qm.install_dir_draft = "/tmp/next-pkg".into();
                qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
            });
            store.apply_quartermaster_update(QuartermasterUpdate::OpResult {
                key: "boot-intake".into(),
                ok: true,
                message: "Imported second".into(),
                installed_ids: vec!["second".into()],
                refresh: false,
            });
            store.quartermaster.with_untracked(|qm| {
                assert!(qm.install_open);
                assert_eq!(qm.install_tab, InstallSourceTab::LocalDir);
                assert_eq!(qm.install_dir_draft, "/tmp/next-pkg");
            });

            // 3. Unedited submission DOES clear its matching draft and closes the sheet cleanly.
            store.install_quartermaster_dir(std::path::PathBuf::from("/tmp/next-pkg"), None);
            store.apply_quartermaster_update(QuartermasterUpdate::OpResult {
                key: "boot-intake".into(),
                ok: true,
                message: "Installed next-pkg".into(),
                installed_ids: vec!["next-pkg".into()],
                refresh: false,
            });
            store.quartermaster.with_untracked(|qm| {
                assert!(!qm.install_open);
                assert!(qm.install_dir_draft.is_empty());
                assert_eq!(qm.mcp_json_draft, r#"{"mcpServers":{"second":{}}}"#);
            });
        });
    }

    #[test]
    fn saved_binding_edits_preserve_boot_effective_grants_until_fresh_host_boot() {
        let mk_active = |access: MountAccess, allow_network: bool| InstalledPackageView {
            id: "github".into(),
            manifest: PackageManifestDoc {
                id: "github".into(),
                revision: "rev-1".into(),
                ..Default::default()
            },
            binding: PackageBindingDoc {
                package_id: "github".into(),
                mode: BindingMode::Active,
                access,
                allow_network,
                ..Default::default()
            },
            ..Default::default()
        };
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

            let initial = mk_active(MountAccess::ReadWrite, true);
            let seq1 = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-1".into(),
                request_seq: seq1,
                packages: vec![initial.clone()],
            });
            assert!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.pending_restart_diff(&initial).is_none())
            );

            let restricted = mk_active(MountAccess::ReadOnly, false);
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
                "boot-2 first observation has no drift"
            );

            // Switching Quartermaster BACK to still-running `boot-1` MUST preserve `boot-1`'s
            // pending-restart warning (rather than recapturing edited grants as boot-effective).
            store.refresh_quartermaster_for_boot("boot-1".into());
            let seq3 = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-1".into(),
                request_seq: seq3,
                packages: vec![restricted.clone()],
            });
            let (eff_after_switch, saved_after_switch) = store
                .quartermaster
                .with_untracked(|qm| qm.pending_restart_diff(&restricted))
                .expect("boot-1 pending restart diff must survive switching A -> B -> A");
            assert_eq!(
                eff_after_switch.as_ref().map(|e| e.summary()),
                Some("Active · ReadWrite · Network allowed".into())
            );
            assert_eq!(saved_after_switch.summary(), "Active · ReadOnly · Confined");

            // Disconnecting/detaching `boot-1` purges its snapshot; a fresh Host restart (`boot-3`)
            // applies the saved grants with no pending-restart warning.
            store.clear_quartermaster_host_cache("boot-1");
            assert!(
                store
                    .quartermaster
                    .with_untracked(|qm| !qm.effective_at_boot_by_boot.contains_key("boot-1"))
            );
            let boot3 =
                crate::agent_bridge::tests::mock_live_instance("boot-3", "/agent/3", "/agent/3");
            store.instances.update(|list| list.push(boot3));
            store.refresh_quartermaster_for_boot("boot-3".into());
            let seq4 = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-3".into(),
                request_seq: seq4,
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
    fn unreadable_binding_stays_unknown_blocks_edits_and_preserves_fileserver_grants() {
        use crate::quartermaster::types::FileserverGrantDirDto;

        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (super::super::inspector::render_inspector(store), store)
        });

        harness.with_agent(move |_| {
            let mut rx = store.record_intents();
            let host =
                crate::agent_bridge::tests::mock_live_instance("boot-unk", "/agent/1", "/agent/1");
            store.instances.set(vec![host]);
            store.select_instance("boot-unk");
            store.open_quartermaster();
            while rx.try_recv().is_ok() {}

            // 1. Load a package whose `binding.json` failed to read (transient I/O / corrupt JSON).
            let mut unreadable = mk_pkg("fileserver-a", "SKILL.md");
            unreadable.binding = PackageBindingDoc {
                package_id: "fileserver-a".into(),
                ..Default::default()
            };
            unreadable.binding_error =
                Some("read /mnt/package/installed/fileserver-a/binding.json: Io".into());
            assert!(!unreadable.binding_known());

            let seq1 = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-unk".into(),
                request_seq: seq1,
                packages: vec![unreadable.clone()],
            });
            while rx.try_recv().is_ok() {}

            // Must NOT fabricate a Catalog boot baseline and must NOT report a pending restart diff.
            store.quartermaster.with_untracked(|qm| {
                assert_eq!(
                    qm.effective_at_boot_by_boot
                        .get("boot-unk")
                        .and_then(|m| m.get("fileserver-a")),
                    Some(&None),
                    "unreadable binding must not fabricate a Catalog effective-at-boot snapshot"
                );
                assert!(qm.pending_restart_diff(&unreadable).is_none());
            });

            // Mutating binding while unreadable MUST fail closed with zero intents and a clear toast.
            store.set_quartermaster_binding(
                "fileserver-a".into(),
                BindingMode::Active,
                MountAccess::ReadOnly,
                false,
            );
            assert!(
                rx.try_recv().is_err(),
                "unreadable binding must fail closed without emitting SetBinding"
            );
            assert!(!store.quartermaster.with_untracked(|qm| qm.mutating));
            assert!(
                store
                    .toast
                    .get_untracked()
                    .is_some_and(|(msg, ok)| !ok && msg.contains("unreadable")),
                "expected fail-closed unreadable-binding toast"
            );

            // 2. Refresh succeeds with real `Active` + fileserver grants -> establishes first valid
            //    baseline (no spurious pending-restart diff) and enables edits preserving all grants.
            let mut valid = mk_pkg("fileserver-a", "SKILL.md");
            valid.binding = PackageBindingDoc {
                package_id: "fileserver-a".into(),
                mode: BindingMode::Active,
                access: MountAccess::ReadWrite,
                allow_network: true,
                host_grant_ids: vec!["grant-1".into()],
                allowed_mounts: vec!["/mnt/host/work".into()],
                grant_dirs: vec![FileserverGrantDirDto {
                    path: "/srv/data".into(),
                    access: MountAccess::ReadOnly,
                }],
                allow_local_unix_sockets: true,
                updated_at: "2026-12-27T00:00:00Z".into(),
            };
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-unk".into(),
                request_seq: seq1,
                packages: vec![valid.clone()],
            });
            store.quartermaster.with_untracked(|qm| {
                assert!(
                    qm.pending_restart_diff(&valid).is_none(),
                    "first valid read after unreadable binding must establish baseline cleanly"
                );
            });

            store.set_quartermaster_binding(
                "fileserver-a".into(),
                BindingMode::Active,
                MountAccess::ReadOnly,
                false,
            );
            match rx.try_recv().expect("SetBinding intent after valid read") {
                Intent::Quartermaster(qm) => match qm.op {
                    QuartermasterOp::SetBinding {
                        access,
                        allow_network,
                        grants,
                        ..
                    } => {
                        assert_eq!(access, MountAccess::ReadOnly);
                        assert!(!allow_network);
                        assert_eq!(grants.host_grant_ids, vec!["grant-1".to_string()]);
                        assert_eq!(grants.allowed_mounts, vec!["/mnt/host/work".to_string()]);
                        assert_eq!(
                            grants.grant_dirs,
                            vec![FileserverGrantDirDto {
                                path: "/srv/data".into(),
                                access: MountAccess::ReadOnly,
                            }]
                        );
                        assert!(grants.allow_local_unix_sockets);
                    }
                    other => panic!("expected SetBinding, got {other:?}"),
                },
                other => panic!("expected Quartermaster intent, got {other:?}"),
            }
        });
        harness.flush_tasks();
    }

    #[test]
    fn composer_package_cache_fetch_deduplicates_in_flight_and_retries_after_failure() {
        let (mut harness, (store, mut rx)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            let rx = store.record_intents();
            crate::desktop::install(store);
            (crate::canvas::composer::composer(store, None), (store, rx))
        });

        harness.with_agent(move |_| {
            let host = crate::agent_bridge::tests::mock_live_instance(
                "boot-retry",
                "/agent/1",
                "/agent/1",
            );
            store.instances.set(vec![host]);
            store.select_instance("boot-retry");
        });
        harness.flush_tasks();
        while rx.try_recv().is_ok() {}

        // 1. Opening a slash query dispatches FetchHostPackages and marks the Host in-flight.
        harness.with_agent(move |_| store.draft.set("/".into()));
        harness.flush_tasks();
        assert!(matches!(
            rx.try_recv().expect("initial FetchHostPackages"),
            Intent::Quartermaster(qm)
                if qm.key == "boot-retry" && matches!(qm.op, QuartermasterOp::FetchHostPackages)
        ));
        harness.with_agent(move |_| {
            assert!(
                store
                    .quartermaster
                    .with_untracked(|qm| qm.host_packages_in_flight.contains("boot-retry"))
            );
            // 2. Typing within the same slash session or calling directly while in-flight deduplicates.
            store.draft.set("/al".into());
            store.fetch_quartermaster_packages_for_boot_cache("boot-retry".into());
        });
        harness.flush_tasks();
        assert!(rx.try_recv().is_err(), "in-flight fetch must deduplicate");

        // 3. Transient failure clears in-flight silently (zero toast/error) and does NOT tight-loop
        //    within the same open slash session.
        harness.with_agent(move |_| {
            store.apply_quartermaster_update(QuartermasterUpdate::HostPackagesFailed {
                key: "boot-retry".into(),
            });
            assert!(
                !store
                    .quartermaster
                    .with_untracked(|qm| qm.host_packages_in_flight.contains("boot-retry"))
            );
            assert!(store.toast.get_untracked().is_none());
            assert!(store.quartermaster.with_untracked(|qm| qm.error.is_none()));
            store.draft.set("/alp".into());
        });
        harness.flush_tasks();
        assert!(
            rx.try_recv().is_err(),
            "same open slash session must not tight-loop retries after failure"
        );

        // 4. Closing the slash popover and opening a new `/` query retries cleanly.
        harness.with_agent(move |_| store.draft.set(String::new()));
        harness.flush_tasks();
        harness.with_agent(move |_| store.draft.set("/".into()));
        harness.flush_tasks();
        assert!(matches!(
            rx.try_recv().expect("retry FetchHostPackages on next slash"),
            Intent::Quartermaster(qm)
                if qm.key == "boot-retry" && matches!(qm.op, QuartermasterOp::FetchHostPackages)
        ));

        // 5. Closing & reopening `/` while the retry is STILL in-flight deduplicates via in-flight set.
        harness.with_agent(move |_| store.draft.set(String::new()));
        harness.flush_tasks();
        harness.with_agent(move |_| store.draft.set("/".into()));
        harness.flush_tasks();
        assert!(
            rx.try_recv().is_err(),
            "reopening `/` while fetch is still in-flight must not emit a duplicate"
        );

        // 6. Successful HostPackagesLoaded populates cache, clears in-flight, and feeds autocomplete.
        harness.with_agent(move |_| {
            store.apply_quartermaster_update(QuartermasterUpdate::HostPackagesLoaded {
                key: "boot-retry".into(),
                packages: vec![mk_pkg("alpha-pkg", "alpha/SKILL.md")],
            });
            assert!(
                !store
                    .quartermaster
                    .with_untracked(|qm| qm.host_packages_in_flight.contains("boot-retry"))
            );
            let hits = crate::canvas::composer::slash_popover_items(store, "/alp");
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].0, "/alpha");
        });
        harness.flush_tasks();
    }
}
