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
