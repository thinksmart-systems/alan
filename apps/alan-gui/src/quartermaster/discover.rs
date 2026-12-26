//! Discover / Search view across signed Taps, Tap Management with explicit TOFU
//! root-key fingerprint verification, and `q.lock` provenance & integrity panel.

use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::components::*;
use crate::state::Store;

use super::phase2_types::{OFFICIAL_TAP_ALIAS, TapMetaDoc, TapSearchHit, TapView};
use super::types::InstalledPackageView;

pub(super) fn short_digest(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= 16 {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(16).collect();
        format!("{prefix}…")
    }
}

/// Returns whether a Discover `TapSearchHit` is already installed locally, matching
/// the canonical Package Store ID (`<tap>-<pkg>` for third-party Taps, `<pkg>` for official).
pub(super) fn is_hit_installed(packages: &[InstalledPackageView], hit: &TapSearchHit) -> bool {
    let target_id = if hit.installed_id.is_empty() {
        hit.id.as_str()
    } else {
        hit.installed_id.as_str()
    };
    packages.iter().any(|p| p.id == target_id)
}

/// Discover & Search browsing across all trusted signed Taps (`/mnt/package/taps/<tap>/index.json`).
pub(super) fn render_discover(store: Store) -> View {
    let hits = computed(move || store.quartermaster.with(|qm| qm.phase2.discover_hits()));
    let tap_options = computed(move || {
        store.quartermaster.with(|qm| {
            let mut opts = vec!["all".to_string()];
            for tap in &qm.phase2.taps {
                if tap.meta.trusted && !tap.meta.pending_tofu {
                    opts.push(tap.alias.clone());
                }
            }
            opts
        })
    });

    let search_bar = row()
        .gap(px(8.0))
        .child(
            view()
                .flex_1()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(R_MD))
                .border_1()
                .border_color(ink::line_strong)
                .bg(ink::card)
                .child(
                    input()
                        .text_size(px(ts::BODY))
                        .placeholder("Search signed Taps (packages, facets, domains)…")
                        .value(move || {
                            store
                                .quartermaster
                                .with(|qm| qm.phase2.discover_query.clone())
                        })
                        .on_change(move |v: &str| {
                            store
                                .quartermaster
                                .update(|qm| qm.phase2.discover_query = v.to_string());
                        }),
                ),
        )
        .child(button_sized(
            "Sync Taps",
            Tone::Plain,
            BtnSize::Sm,
            move || {
                store.sync_quartermaster_tap(None);
            },
        ));

    let tap_chips = row().flex_wrap().gap(px(6.0)).child(each(
        move || tap_options.get(),
        Clone::clone,
        move |opt, _| {
            let alias = opt.get();
            let sel_alias = alias.clone();
            let click_alias = alias.clone();
            let label = if alias == "all" {
                "All Trusted Taps".to_string()
            } else {
                alias
            };
            segment(
                label,
                move || {
                    store.quartermaster.with(|qm| {
                        let cur = qm.phase2.discover_tap_filter.as_str();
                        (cur.is_empty() && sel_alias == "all") || cur == sel_alias
                    })
                },
                move || {
                    store.quartermaster.update(|qm| {
                        qm.phase2.discover_tap_filter = click_alias.clone();
                    });
                },
            )
        },
    ));

    column()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .gap(px(0.0))
        .child(
            column()
                .px(px(20.0))
                .py(px(14.0))
                .gap(px(10.0))
                .bg(ink::sidebar)
                .child(
                    row()
                        .items_center()
                        .gap(px(8.0))
                        .child(title("Discover Signed Packages"))
                        .child(view().flex_1())
                        .child(caption(move || {
                            format!("{} package(s) indexed", hits.with(Vec::len))
                        })),
                )
                .child(small(
                    "Unqualified names resolve solely in alan-official. Community taps require explicit <tap>/<pkg> qualification and TOFU root-key approval.",
                ))
                .child(search_bar)
                .child(tap_chips),
        )
        .child(divider_h())
        .child(
            scroll()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .child(
                    column()
                        .w_full()
                        .p(px(20.0))
                        .gap(px(10.0))
                        .child(when(
                            move || hits.with(Vec::is_empty),
                            move || {
                                card()
                                    .p(px(16.0))
                                    .gap(px(8.0))
                                    .child(body("No signed packages match this query yet."))
                                    .child(small(
                                        "Sync your registered Taps or approve a pending community Tap under Taps & Lock.",
                                    ))
                            },
                        ))
                        .child(each(
                            move || hits.get(),
                            |h: &TapSearchHit| {
                                (
                                    h.tap.clone(),
                                    h.package_ref.clone(),
                                    h.version.clone(),
                                    h.tree_sha256.clone(),
                                )
                            },
                            move |item, _| discover_hit_card(store, &item.get()),
                        )),
                ),
        )
}

fn discover_hit_card(store: Store, hit: &TapSearchHit) -> View {
    let stage_ref = hit.package_ref.clone();
    let mut badges = row().flex_wrap().gap(px(4.0));
    if hit.official {
        badges = badges.child(tag_toned(OFFICIAL_TAP_ALIAS, ink::run, ink::run_wash));
    } else {
        badges = badges.child(tag_toned(hit.tap.clone(), ink::accent, ink::accent_wash));
    }
    for facet in &hit.facets {
        badges = badges.child(tag_toned(facet.clone(), ink::muted, ink::select));
    }
    if hit.is_attested() {
        badges = badges.child(tag_toned("Attested", ink::run, ink::run_wash));
    }
    let domains_text = if hit.network_domains.is_empty() {
        "Offline".to_string()
    } else {
        format!("Network: {}", hit.network_domains.join(", "))
    };
    let hit_for_check = hit.clone();

    card()
        .p(px(14.0))
        .gap(px(8.0))
        .child(
            row()
                .items_center()
                .gap(px(8.0))
                .child(
                    body(hit.package_ref.clone())
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate(),
                )
                .child(caption(format!("v{}", hit.version)))
                .child(view().flex_1())
                .child(button_sized(
                    move || {
                        if store
                            .quartermaster
                            .with(|qm| is_hit_installed(&qm.packages, &hit_for_check))
                        {
                            "Stage Upgrade"
                        } else {
                            "Stage & Review"
                        }
                    },
                    Tone::Primary,
                    BtnSize::Xs,
                    move || store.stage_quartermaster_remote(stage_ref.clone(), "operator"),
                )),
        )
        .child(when(
            {
                let has_desc = hit.description.as_deref().is_some_and(|d| !d.is_empty());
                move || has_desc
            },
            {
                let desc = hit.description.clone().unwrap_or_default();
                move || small(desc.clone())
            },
        ))
        .child(badges)
        .child(
            row()
                .flex_wrap()
                .gap(px(12.0))
                .child(caption(domains_text))
                .child(mono_small(format!(
                    "tree={} · commit={}",
                    short_digest(&hit.tree_sha256),
                    short_digest(&hit.commit)
                ))),
        )
}

/// Tap Management (with explicit human TOFU root-key fingerprint approval) + `q.lock` panel.
pub(super) fn render_taps_and_lock(store: Store) -> View {
    let taps = computed(move || store.quartermaster.with(|qm| qm.phase2.taps.clone()));
    let pending_tofu = computed(move || {
        store
            .quartermaster
            .with(|qm| qm.phase2.active_tofu_tap().cloned())
    });
    let lock_entries = computed(move || {
        store.quartermaster.with(|qm| {
            qm.phase2
                .lock_doc
                .as_ref()
                .map(|doc| doc.packages.clone())
                .unwrap_or_default()
        })
    });

    let add_form = card()
        .p(px(14.0))
        .gap(px(10.0))
        .child(body("Add Third-Party Signed Git Tap").font_weight(FontWeight::SEMIBOLD))
        .child(small(
            "Adding a third-party Tap stages its TUF root metadata first. You must explicitly verify and approve its Ed25519 root-key fingerprint (TOFU) before its `<tap>/<pkg>` index is trusted.",
        ))
        .child(
            row()
                .flex_wrap()
                .gap(px(8.0))
                .child(
                    view()
                        .w(px(170.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(R_MD))
                        .border_1()
                        .border_color(ink::line_strong)
                        .bg(ink::window)
                        .child(
                            input()
                                .text_size(px(ts::BODY))
                                .placeholder("alias (e.g. community)")
                                .value(move || {
                                    store
                                        .quartermaster
                                        .with(|qm| qm.phase2.tap_alias_draft.clone())
                                })
                                .on_change(move |v: &str| {
                                    store
                                        .quartermaster
                                        .update(|qm| qm.phase2.tap_alias_draft = v.to_string());
                                }),
                        ),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w(px(220.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(R_MD))
                        .border_1()
                        .border_color(ink::line_strong)
                        .bg(ink::window)
                        .child(
                            input()
                                .text_size(px(ts::BODY))
                                .placeholder("https://example.org/alan-tap")
                                .value(move || {
                                    store
                                        .quartermaster
                                        .with(|qm| qm.phase2.tap_url_draft.clone())
                                })
                                .on_change(move |v: &str| {
                                    store
                                        .quartermaster
                                        .update(|qm| qm.phase2.tap_url_draft = v.to_string());
                                }),
                        ),
                )
                .child(button_sized("Fetch Root Key", Tone::Primary, BtnSize::Sm, move || {
                    let (alias, url) = store.quartermaster.with_untracked(|qm| {
                        (
                            qm.phase2.tap_alias_draft.clone(),
                            qm.phase2.tap_url_draft.clone(),
                        )
                    });
                    store.add_quartermaster_tap(alias, url, None);
                })),
        );

    column()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .gap(px(0.0))
        .child(
            scroll().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(
                column()
                    .w_full()
                    .p(px(20.0))
                    .gap(px(16.0))
                    .child(dynamic(move || match pending_tofu.get() {
                        Some(meta) => tofu_confirmation_card(store, &meta),
                        None => view(),
                    }))
                    .child(add_form)
                    .child(
                        column()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(section("Registered Signed Taps"))
                                    .child(view().flex_1())
                                    .child(button_sized(
                                        "Sync All",
                                        Tone::Plain,
                                        BtnSize::Xs,
                                        move || store.sync_quartermaster_tap(None),
                                    )),
                            )
                            .child(when(
                                move || taps.with(Vec::is_empty),
                                || caption("No Taps projected under /mnt/package/taps/ yet."),
                            ))
                            .child(each(
                                move || taps.get(),
                                |t: &TapView| {
                                    (
                                        t.alias.clone(),
                                        t.meta.trusted,
                                        t.meta.pending_tofu,
                                        t.meta.targets_version,
                                        t.status.package_count,
                                    )
                                },
                                move |item, _| tap_row_card(store, &item.get()),
                            )),
                    )
                    .child(lock_section(store, lock_entries)),
            ),
        )
}

fn tofu_confirmation_card(store: Store, meta: &TapMetaDoc) -> View {
    let alias_approve = meta.alias.clone();
    let fp_approve = meta.root_fingerprint.clone();
    let alias_reject = meta.alias.clone();
    view()
        .w_full()
        .p(px(14.0))
        .rounded(px(R_MD))
        .border_1()
        .border_color(ink::wait)
        .bg(ink::warn_wash)
        .child(
            column()
                .gap(px(8.0))
                .child(
                    row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            body(format!(
                                "TOFU Root-Key Verification Required · `{}`",
                                meta.alias
                            ))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ink::wait),
                        )
                        .child(tag_toned(
                            format!("scope: {}/<pkg>", meta.alias),
                            ink::accent,
                            ink::accent_wash,
                        )),
                )
                .child(small(format!(
                    "Verify this Ed25519 root-key fingerprint out-of-band before trusting `{}`. Packages from this Tap must be referenced as `{}/<pkg>` and can never shadow official or preinstalled IDs.",
                    meta.url, meta.alias
                )))
                .child(
                    card().p(px(10.0)).gap(px(4.0)).child(
                        mono_small(format!("root_fingerprint: {}", meta.root_fingerprint))
                            .selectable(true),
                    ),
                )
                .child(
                    row()
                        .gap(px(8.0))
                        .child(view().flex_1())
                        .child(button_sized("Reject & Remove", Tone::Danger, BtnSize::Sm, move || {
                            store.remove_quartermaster_tap(alias_reject.clone());
                        }))
                        .child(button_sized(
                            "Trust Fingerprint & Sync",
                            Tone::Primary,
                            BtnSize::Sm,
                            move || {
                                store.approve_quartermaster_tap_tofu(
                                    alias_approve.clone(),
                                    fp_approve.clone(),
                                );
                            },
                        )),
                ),
        )
}

fn tap_row_card(store: Store, tap: &TapView) -> View {
    let alias_sync = tap.alias.clone();
    let alias_remove = tap.alias.clone();
    let alias_title = tap.alias.clone();
    let status_badge = if tap.meta.official {
        tag_toned("official", ink::run, ink::run_wash)
    } else if tap.meta.trusted && !tap.meta.pending_tofu {
        tag_toned("trusted", ink::run, ink::run_wash)
    } else {
        tag_toned("pending TOFU", ink::wait, ink::warn_wash)
    };
    let scope_badge = if tap.meta.official {
        tag_toned("unqualified <pkg>", ink::muted, ink::select)
    } else {
        tag_toned(
            format!("{}/<pkg>", tap.alias),
            ink::accent,
            ink::accent_wash,
        )
    };

    card()
        .p(px(12.0))
        .gap(px(6.0))
        .child(
            row()
                .items_center()
                .gap(px(8.0))
                .child(body(tap.alias.clone()).font_weight(FontWeight::SEMIBOLD))
                .child(status_badge)
                .child(scope_badge)
                .child(view().flex_1())
                .child(button_sized("Sync", Tone::Plain, BtnSize::Xs, move || {
                    store.sync_quartermaster_tap(Some(alias_sync.clone()));
                }))
                .child(when(
                    {
                        let removable = !tap.meta.official;
                        move || removable
                    },
                    move || {
                        let id = alias_remove.clone();
                        let label = alias_title.clone();
                        button_sized("Remove", Tone::Danger, BtnSize::Xs, move || {
                            let target = id.clone();
                            store.request_confirm(
                                format!("Remove tap `{label}`?"),
                                "Removes this third-party Tap registration from Package Service. Already-installed packages remain in Catalog.",
                                "Remove Tap",
                                move || store.remove_quartermaster_tap(target.clone()),
                            );
                        })
                    },
                )),
        )
        .child(path(tap.meta.url.clone()))
        .child(
            row()
                .flex_wrap()
                .gap(px(12.0))
                .child(caption(format!("{} package(s)", tap.status.package_count)))
                .child(mono_small(format!(
                    "fp={} · root v{} · targets v{}",
                    short_digest(&tap.meta.root_fingerprint),
                    tap.meta.root_version,
                    tap.meta.targets_version
                ))),
        )
        .child(when(
            {
                let has_err = tap.meta.error.is_some();
                move || has_err
            },
            {
                let err = tap.meta.error.clone().unwrap_or_default();
                move || small(err.clone()).text_color(ink::danger)
            },
        ))
}

fn lock_section(
    store: Store,
    lock_entries: Memo<Vec<super::phase2_types::PackageLockEntryDoc>>,
) -> View {
    column()
        .gap(px(8.0))
        .child(
            row()
                .items_center()
                .gap(px(8.0))
                .child(section("Content-Addressed q.lock"))
                .child(mono_small("/mnt/package/lock"))
                .child(view().flex_1())
                .child(button_sized(
                    "Verify Lock",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
                        store.verify_quartermaster_lock();
                    },
                ))
                .child(button_sized(
                    "Sync --locked",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || store.sync_quartermaster_locked(),
                )),
        )
        .child(when(
            move || {
                store
                    .quartermaster
                    .with(|qm| qm.phase2.verify_summary.is_some())
            },
            move || {
                card().p(px(10.0)).child(
                    small(move || {
                        store.quartermaster.with(|qm| {
                            qm.phase2
                                .verify_summary
                                .as_ref()
                                .map(|(_, msg)| msg.clone())
                                .unwrap_or_default()
                        })
                    })
                    .text_color(move || {
                        if store
                            .quartermaster
                            .with(|qm| qm.phase2.verify_summary.as_ref().is_some_and(|(ok, _)| *ok))
                        {
                            ink::run()
                        } else {
                            ink::danger()
                        }
                    }),
                )
            },
        ))
        .child(when(
            move || lock_entries.with(Vec::is_empty),
            || caption("No packages pinned in /mnt/package/lock yet."),
        ))
        .child(each(
            move || lock_entries.get(),
            |e| (e.id.clone(), e.revision.clone(), e.tree_sha256.clone()),
            |item, _| {
                let entry = item.get();
                let label = entry
                    .package_ref
                    .clone()
                    .unwrap_or_else(|| entry.id.clone());
                card()
                    .p(px(10.0))
                    .gap(px(4.0))
                    .child(
                        row()
                            .items_center()
                            .gap(px(8.0))
                            .child(small(label).font_weight(FontWeight::MEDIUM))
                            .child(caption(
                                entry.version.clone().unwrap_or_else(|| "local".into()),
                            ))
                            .child(view().flex_1())
                            .child(mono_small(format!(
                                "tree={}",
                                short_digest(&entry.tree_sha256)
                            ))),
                    )
                    .child(caption(format!(
                        "tap={} · signer={}",
                        entry.tap.as_deref().unwrap_or("local"),
                        entry.signer_key_id.as_deref().unwrap_or("unsigned/local")
                    )))
            },
        ))
}
