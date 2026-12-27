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
    let mode_tag = match pkg.effective_binding_mode() {
        BindingMode::Active => tag_toned("Active", ink::run, ink::run_wash),
        BindingMode::Manuals => tag_toned("Manuals", ink::accent, ink::accent_wash),
        BindingMode::Catalog => tag_toned("Catalog", ink::muted, ink::select),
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
}
