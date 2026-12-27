//! Right-side Quartermaster Inspector: Overview, Grants & Runtime, Secrets, and Manuals & Help.

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::{InputParts, use_part};

use crate::agent_bridge::ids;
use crate::components::*;
use crate::state::Store;

use super::list::binding_pill;
use super::types::{BindingMode, InstalledPackageView, MountAccess};

pub(super) fn render_inspector(store: Store) -> View {
    let selected = computed(move || {
        store
            .quartermaster
            .with(|qm| qm.selected_package().cloned())
    });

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
            .child(when(
                move || selected.with(Option::is_none),
                || {
                    column()
                        .py(px(28.0))
                        .gap(px(6.0))
                        .child(title("Select a package"))
                        .child(small(
                            "Inspect manuals, mount paths, runtime grants, and Host Store secrets from /mnt/package.",
                        ))
                },
            ))
            .child(each(
                move || selected.get().into_iter().collect::<Vec<_>>(),
                |pkg: &InstalledPackageView| {
                    (
                        pkg.id.clone(),
                        pkg.manifest.revision.clone(),
                        pkg.binding.mode,
                        pkg.binding.access,
                        pkg.binding.allow_network,
                        pkg.status.reference_count,
                        pkg.status.secrets.clone(),
                        pkg.has_unpinned_runner(),
                        pkg.status.upgrade_held,
                        pkg.status.pending_upgrade_id.clone(),
                    )
                },
                move |pkg_sig, _| {
                    let pkg = pkg_sig.get();
                    column()
                        .w_full()
                        .gap(px(16.0))
                        .child(super::review::held_upgrade_banner(store, &pkg))
                        .child(overview_section(store, &pkg))
                        .child(grants_section(store, &pkg))
                        .child(secrets_section(store, &pkg))
                        .child(manuals_and_help_section(store, &pkg))
                },
            )),
            ),
        )
}

fn section_bar(heading: &'static str, hint: Option<String>) -> View {
    let mut top = row().child(section(heading)).child(view().flex_1());
    if let Some(h) = hint {
        top = top.child(path(h));
    }
    column().gap(px(6.0)).child(top).child(divider_h())
}

fn overview_section(store: Store, pkg: &InstalledPackageView) -> View {
    let version = pkg
        .manifest
        .version
        .as_deref()
        .or(pkg.provenance.version.as_deref())
        .unwrap_or("local");
    let mut facet_row = row().flex_wrap().gap(px(6.0));
    for label in pkg.facet_display_labels() {
        facet_row = facet_row.child(tag_toned(label, ink::accent, ink::accent_wash));
    }

    let mut meta = column().gap(px(4.0)).child(
        row()
            .flex_wrap()
            .gap(px(12.0))
            .child(caption(format!("version: {version}")))
            .child(caption(format!(
                "revision: {}",
                short_hash(&pkg.manifest.revision)
            )))
            .child(caption(format!("state: {}", pkg.status.state)))
            .child(caption(format!(
                "active refs: {}",
                pkg.status.reference_count
            ))),
    );

    let mut prov_parts = Vec::new();
    if !pkg.provenance.source_kind.is_empty() {
        prov_parts.push(format!("source={}", pkg.provenance.source_kind));
    }
    if let Some(tap) = pkg.provenance.tap.as_deref().filter(|s| !s.is_empty()) {
        prov_parts.push(format!("tap={tap}"));
    }
    if let Some(name) = pkg
        .provenance
        .source_name
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        prov_parts.push(format!("from={name}"));
    }
    if let Some(commit) = pkg.provenance.commit.as_deref().filter(|s| !s.is_empty()) {
        prov_parts.push(format!("commit={}", short_hash(commit)));
    }
    if !pkg.provenance.tree_sha256.is_empty() {
        prov_parts.push(format!("tree={}", short_hash(&pkg.provenance.tree_sha256)));
    }
    let lock_entry = store
        .quartermaster
        .with_untracked(|qm| qm.phase2.lock_entry_for(&pkg.id).cloned());
    if let Some(lock) = &lock_entry {
        prov_parts.push(format!("q.lock={}", short_hash(&lock.tree_sha256)));
    }
    if !prov_parts.is_empty() {
        meta = meta.child(path(prov_parts.join(" · ")));
    }

    let upgrade_ref = resolve_upgrade_ref(pkg, lock_entry.as_ref());
    let mut title_row = row()
        .gap(px(8.0))
        .child(display(pkg.id.clone()).flex_1().min_w(px(0.0)).truncate())
        .child(binding_pill(pkg));
    if let Some(pkg_ref) = upgrade_ref {
        title_row = title_row.child(button_sized(
            "Upgrade",
            Tone::Plain,
            BtnSize::Xs,
            move || {
                store.upgrade_quartermaster_package(pkg_ref.clone());
            },
        ));
    }

    let mut col = column()
        .gap(px(8.0))
        .child(title_row)
        .child(small(pkg.summary_line()))
        .child(facet_row)
        .child(meta);

    if pkg.has_unpinned_runner() {
        col = col.child(
            view()
                .w_full()
                .p(px(10.0))
                .rounded(px(R_SM))
                .border_1()
                .border_color(ink::wait)
                .bg(ink::warn_wash)
                .child(
                    column()
                        .gap(px(2.0))
                        .child(
                            body("Unpinned external runner (`unpinned_runner`)")
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ink::wait),
                        )
                        .child(small(
                            "This package uses a floating launcher (npx/uvx/bunx/pip) that fetches unpinned code at runtime. Prefer a self-contained hash-verified package when available.",
                        )),
                ),
        );
    }

    col
}

fn grants_section(store: Store, pkg: &InstalledPackageView) -> View {
    let mut col = column().gap(px(10.0)).child(section_bar(
        "Saved Configuration (Applied on Host Boot)",
        Some(format!("/mnt/package/installed/{}/ctl", pkg.id)),
    ));

    if let Some((effective_opt, saved)) =
        store.quartermaster.with(|qm| qm.pending_restart_diff(pkg))
    {
        let eff_text = effective_opt
            .map(|e| e.summary())
            .unwrap_or_else(|| "Not active at boot".into());
        col = col.child(
            column()
                .p(px(10.0))
                .gap(px(4.0))
                .rounded(px(R_MD))
                .border_1()
                .border_color(ink::wait)
                .bg(ink::warn_wash)
                .child(
                    row()
                        .gap(px(6.0))
                        .items_center()
                        .child(tag_toned("Restart Host to apply", ink::wait, ink::card))
                        .child(
                            small("Live services keep boot-time grants until this Host restarts.")
                                .text_color(ink::text),
                        ),
                )
                .child(caption(format!(
                    "First observed (this Host boot): {eff_text}"
                )))
                .child(caption(format!(
                    "Saved (next Host boot): {}",
                    saved.summary()
                ))),
        );
    }

    let preinstalled = pkg.is_preinstalled();
    let cur_mode = pkg.binding.mode;
    let cur_access = pkg.binding.access;
    let cur_net = pkg.binding.allow_network;
    let grants_busy = move || store.quartermaster.with(|qm| qm.mutating || qm.loading);
    let grants_busy_untracked = move || {
        store
            .quartermaster
            .with_untracked(|qm| qm.mutating || qm.loading)
    };

    col = col.child(when(grants_busy, || {
        caption("Saving configuration — waiting for Host confirmation…")
    }));

    let mut mode_bar = segmented_bar();
    for mode in BindingMode::ALL {
        let pkg_id = pkg.id.clone();
        mode_bar = mode_bar.child(segment(
            mode.label(),
            move || cur_mode == mode,
            move || {
                if !grants_busy_untracked() {
                    store.set_quartermaster_binding(pkg_id.clone(), mode, cur_access, cur_net);
                }
            },
        ));
    }
    mode_bar = mode_bar.opacity(move || if grants_busy() { 0.5_f32 } else { 1.0_f32 });

    col = col.child(
        row()
            .flex_wrap()
            .gap(px(12.0))
            .child(
                column()
                    .flex_1()
                    .min_w(px(160.0))
                    .gap(px(2.0))
                    .child(body("Saved activation level").font_weight(FontWeight::MEDIUM))
                    .child(small(if preinstalled {
                        "Built-in package (cannot be uninstalled) · Saved configuration applied on Host boot: Catalog = zero authority · Manuals = RO /man · Active = runtime enabled."
                    } else {
                        "Saved configuration applied on Host boot: Catalog = zero authority · Manuals = RO /man only · Active = runtime enabled."
                    })),
            )
            .child(mode_bar),
    );

    let runtime_active = cur_mode == BindingMode::Active;

    if pkg.has_services() {
        let pkg_ro = pkg.id.clone();
        let pkg_rw = pkg.id.clone();
        let access_bar = segmented_bar()
            .child(segment(
                "ReadOnly",
                move || cur_access == MountAccess::ReadOnly,
                move || {
                    if runtime_active && !grants_busy_untracked() {
                        store.set_quartermaster_binding(
                            pkg_ro.clone(),
                            cur_mode,
                            MountAccess::ReadOnly,
                            cur_net,
                        );
                    }
                },
            ))
            .child(segment(
                "ReadWrite",
                move || cur_access == MountAccess::ReadWrite,
                move || {
                    if runtime_active && !grants_busy_untracked() {
                        store.set_quartermaster_binding(
                            pkg_rw.clone(),
                            cur_mode,
                            MountAccess::ReadWrite,
                            cur_net,
                        );
                    }
                },
            ))
            .opacity(move || {
                if !runtime_active || grants_busy() {
                    0.5_f32
                } else {
                    1.0_f32
                }
            });
        col = col.child(
            row()
                .flex_wrap()
                .gap(px(12.0))
                .child(
                    column()
                        .flex_1()
                        .min_w(px(160.0))
                        .gap(px(2.0))
                        .child(body("Service mount access").font_weight(FontWeight::MEDIUM))
                        .child(small(if runtime_active {
                            "ReadOnly permits discovery; ReadWrite enables policy-gated writes and mcp2fs calls."
                        } else {
                            "Switch activation to Active first to configure ReadOnly/ReadWrite mount access."
                        })),
                )
                .child(access_bar),
        );

        let mounts = pkg.mount_paths();
        if !mounts.is_empty() {
            let mut mount_row = row().flex_wrap().gap(px(6.0));
            for mount_path in mounts {
                let target_mount = mount_path.clone();
                mount_row = mount_row.child(button_sized(
                    format!("{mount_path} ↗"),
                    Tone::Plain,
                    BtnSize::Xs,
                    move || store.jump_to_namespace_mount(&target_mount),
                ));
            }
            col = col.child(
                row()
                    .flex_wrap()
                    .gap(px(10.0))
                    .child(
                        column()
                            .flex_1()
                            .min_w(px(160.0))
                            .gap(px(2.0))
                            .child(body("Live mount tree").font_weight(FontWeight::MEDIUM))
                            .child(small(
                                "Open this service's mounted aP tree in an adjacent Namespace tile.",
                            )),
                    )
                    .child(mount_row),
            );
        }
    }

    if pkg.declares_network() || cur_net {
        let domains = pkg.declared_network_domains();
        let pkg_off = pkg.id.clone();
        let pkg_on = pkg.id.clone();
        let net_bar = segmented_bar()
            .child(segment(
                "Confined",
                move || !cur_net,
                move || {
                    if runtime_active && !grants_busy_untracked() {
                        store.set_quartermaster_binding(
                            pkg_off.clone(),
                            cur_mode,
                            cur_access,
                            false,
                        );
                    }
                },
            ))
            .child(segment(
                "Allow network",
                move || cur_net,
                move || {
                    if runtime_active && !grants_busy_untracked() {
                        store.set_quartermaster_binding(pkg_on.clone(), cur_mode, cur_access, true);
                    }
                },
            ))
            .opacity(move || {
                if !runtime_active || grants_busy() {
                    0.5_f32
                } else {
                    1.0_f32
                }
            });
        let domain_copy = if !runtime_active {
            if domains.is_empty() {
                "Switch activation to Active first to grant outbound network.".to_string()
            } else {
                format!(
                    "Switch activation to Active first to grant network ({}).",
                    domains.join(", ")
                )
            }
        } else if domains.is_empty() {
            "No explicit network_domains declared in manifest.".to_string()
        } else {
            format!("Declared network_domains: {}", domains.join(", "))
        };
        col = col.child(
            row()
                .flex_wrap()
                .gap(px(12.0))
                .child(
                    column()
                        .flex_1()
                        .min_w(px(160.0))
                        .gap(px(2.0))
                        .child(body("Outbound network").font_weight(FontWeight::MEDIUM))
                        .child(small(domain_copy)),
                )
                .child(net_bar),
        );
    }

    if !preinstalled {
        let remove_id = pkg.id.clone();
        let remove_title = pkg.id.clone();
        col = col.child(
            row()
                .pt(px(4.0))
                .child(view().flex_1())
                .child(
                    button_sized("Uninstall", Tone::Danger, BtnSize::Xs, move || {
                        if grants_busy_untracked() {
                            return;
                        }
                        let id = remove_id.clone();
                        store.request_confirm(
                            format!("Uninstall {remove_title}?"),
                            format!(
                                "This unbinds `{remove_title}` and removes it from Package Service via /mnt/package."
                            ),
                            "Uninstall",
                            move || store.uninstall_quartermaster_package(id.clone()),
                        );
                    })
                    .opacity(move || if grants_busy() { 0.5_f32 } else { 1.0_f32 }),
                ),
        );
    }

    col
}

fn secrets_section(store: Store, pkg: &InstalledPackageView) -> View {
    let secrets = pkg.effective_secrets();
    if secrets.is_empty() {
        return view();
    }
    let secret_parts = use_part::<InputParts>(ids::QUARTERMASTER_SECRET_INPUT);
    let can_write_local = move || {
        store.quartermaster_local_store_access() == super::store::LocalStoreAccess::CanonicalLocal
    };
    let mut col = column()
        .gap(px(8.0))
        .child(section_bar(
            "Host Store Secrets",
            Some("Host Store stdin only · never written to /mnt/package".into()),
        ))
        .child(when(
            move || {
                matches!(
                    store.quartermaster_local_store_access(),
                    super::store::LocalStoreAccess::RemoteProxy
                        | super::store::LocalStoreAccess::IsolatedHost
                )
            },
            move || {
                view()
                    .w_full()
                    .p(px(10.0))
                    .rounded(px(R_SM))
                    .border_1()
                    .border_color(ink::line_strong)
                    .bg(ink::well)
                    .child(small(move || match store.quartermaster_local_store_access() {
                        super::store::LocalStoreAccess::RemoteProxy => {
                            "Paired remote Host — configure or rotate Host Store secrets directly on the remote Host (`alan q set-secret <credential_id>`)."
                        }
                        super::store::LocalStoreAccess::IsolatedHost => {
                            "Isolated / Local VM Host — configure or rotate Host Store secrets inside that Host's environment (`alan q set-secret <credential_id>`)."
                        }
                        _ => "",
                    }))
            },
        ));

    for sec in secrets {
        let cred_id = sec.credential_id.clone();
        let cred_edit = sec.credential_id.clone();
        let cred_submit = sec.credential_id.clone();
        let cred_check = sec.credential_id.clone();
        let badge = if sec.present {
            tag_toned("Configured", ink::run, ink::run_wash)
        } else {
            tag_toned("Missing", ink::wait, ink::warn_wash)
        };
        let detail = if sec.env.is_empty() {
            format!(
                "kind: {}",
                if sec.kind.is_empty() {
                    "secret"
                } else {
                    &sec.kind
                }
            )
        } else {
            format!(
                "env: {} · kind: {}",
                sec.env,
                if sec.kind.is_empty() {
                    "secret"
                } else {
                    &sec.kind
                }
            )
        };

        let is_editing = move || {
            can_write_local()
                && store
                    .quartermaster
                    .with(|qm| qm.secret_target_id.as_deref() == Some(cred_check.as_str()))
        };
        let parts_clone = secret_parts.clone();
        let present = sec.present;
        col = col.child(
            column()
                .p(px(10.0))
                .gap(px(8.0))
                .rounded(px(R_SM))
                .border_1()
                .border_color(ink::line)
                .bg(ink::card)
                .child(
                    row()
                        .gap(px(8.0))
                        .child(
                            column()
                                .flex_1()
                                .min_w(px(0.0))
                                .gap(px(2.0))
                                .child(mono(cred_id).font_weight(FontWeight::MEDIUM))
                                .child(caption(detail)),
                        )
                        .child(badge)
                        .child(when(can_write_local, move || {
                            let cred_edit = cred_edit.clone();
                            button_sized(
                                if present { "Rotate" } else { "Configure" },
                                Tone::Plain,
                                BtnSize::Xs,
                                move || {
                                    store.quartermaster.update(|qm| {
                                        if qm.secret_target_id.as_deref()
                                            == Some(cred_edit.as_str())
                                        {
                                            qm.secret_target_id = None;
                                            qm.secret_draft.clear();
                                        } else {
                                            qm.secret_target_id = Some(cred_edit.clone());
                                            qm.secret_draft.clear();
                                        }
                                    });
                                },
                            )
                        })),
                )
                .child(when(is_editing, move || {
                    let cid_save = cred_submit.clone();
                    let cid_enter = cred_submit.clone();
                    let inp = input()
                        .w_full()
                        .masked(true)
                        .text_size(px(ts::SMALL))
                        .placeholder("Paste secret value (piped strictly to Host Store stdin)…")
                        .value(move || store.quartermaster.with(|qm| qm.secret_draft.clone()))
                        .on_submit(move |val: &str| {
                            if !val.trim().is_empty() {
                                store.save_quartermaster_secret(cid_enter.clone(), val.to_string());
                            }
                        });
                    let bound_input = if let Some(p) = &parts_clone {
                        p.bind_text_input(inp)
                    } else {
                        inp.on_change(move |v: &str| {
                            store
                                .quartermaster
                                .update(|qm| qm.secret_draft = v.to_string());
                        })
                    };
                    row()
                        .gap(px(8.0))
                        .child(
                            view()
                                .flex_1()
                                .h(px(28.0))
                                .px(px(8.0))
                                .rounded(px(R_SM))
                                .border_1()
                                .border_color(ink::line_strong)
                                .bg(ink::well)
                                .flex()
                                .items_center()
                                .child(bound_input),
                        )
                        .child(button_sized(
                            "Save to Host Store",
                            Tone::Primary,
                            BtnSize::Xs,
                            move || {
                                let val = store
                                    .quartermaster
                                    .with_untracked(|qm| qm.secret_draft.clone());
                                if !val.trim().is_empty() {
                                    store.save_quartermaster_secret(cid_save.clone(), val);
                                }
                            },
                        ))
                })),
        );
    }

    col
}

fn manuals_and_help_section(store: Store, pkg: &InstalledPackageView) -> View {
    let mut col = column().gap(px(10.0)).child(section_bar(
        "Manuals & CLI Help",
        Some(format!("/mnt/package/installed/{}/man", pkg.id)),
    ));

    if !pkg.manual_paths.is_empty() {
        let mut selector = row().flex_wrap().gap(px(6.0));
        for man_path in &pkg.manual_paths {
            let pkg_id = pkg.id.clone();
            let mp_click = man_path.clone();
            let mp_active = man_path.clone();
            selector = selector.child(segment(
                man_path.clone(),
                move || {
                    store
                        .quartermaster
                        .with(|qm| qm.selected_manual.as_deref() == Some(mp_active.as_str()))
                },
                move || store.read_quartermaster_manual(pkg_id.clone(), mp_click.clone()),
            ));
        }
        col = col.child(selector).child(
            column()
                .w_full()
                .p(px(12.0))
                .rounded(px(R_MD))
                .border_1()
                .border_color(ink::line)
                .bg(ink::well)
                .child(when(
                    move || store.quartermaster.with(|qm| qm.manual_loading),
                    || small("Loading manual over /mnt/package…"),
                ))
                .child(when(
                    move || store.quartermaster.with(|qm| qm.manual_error.is_some()),
                    move || {
                        small(move || {
                            store
                                .quartermaster
                                .with(|qm| qm.manual_error.clone().unwrap_or_default())
                        })
                        .text_color(ink::danger)
                    },
                ))
                .child(when(
                    move || store.quartermaster.with(|qm| qm.manual_content.is_some()),
                    move || {
                        mono(move || {
                            store
                                .quartermaster
                                .with(|qm| qm.manual_content.clone().unwrap_or_default())
                        })
                        .selectable(true)
                    },
                )),
        );
    } else {
        col = col.child(small(
            "This package does not export /man documentation files.",
        ));
    }

    if !pkg.manifest.facets.commands.is_empty() {
        let mut cmds = column().gap(px(6.0)).child(section("CLI Commands (/bin)"));
        for cmd in &pkg.manifest.facets.commands {
            let help_hint = format!("/bin/{} --help", cmd.name);
            cmds = cmds.child(
                column()
                    .p(px(10.0))
                    .gap(px(4.0))
                    .rounded(px(R_SM))
                    .border_1()
                    .border_color(ink::line)
                    .bg(ink::card)
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(
                                mono(format!("/bin/{}", cmd.name)).font_weight(FontWeight::MEDIUM),
                            )
                            .child(view().flex_1())
                            .child(path(help_hint)),
                    )
                    .child(small(cmd.description.clone()))
                    .child(caption(format!(
                        "entrypoint: {} · args: {} · timeout: {}s",
                        cmd.entrypoint,
                        if cmd.arguments.is_empty() {
                            "argv"
                        } else {
                            &cmd.arguments
                        },
                        cmd.timeout_secs
                    ))),
            );
        }
        col = col.child(cmds);
    }

    if !pkg.manifest.facets.llm_drivers.is_empty() {
        let mut drivers = column()
            .gap(px(6.0))
            .child(section("LLM Drivers (/mnt/llm/drivers)"));
        for drv in &pkg.manifest.facets.llm_drivers {
            drivers = drivers.child(
                column()
                    .p(px(10.0))
                    .gap(px(4.0))
                    .rounded(px(R_SM))
                    .border_1()
                    .border_color(ink::line)
                    .bg(ink::card)
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(body(drv.display_name.clone()).font_weight(FontWeight::MEDIUM))
                            .child(tag_toned(
                                drv.protocol.clone(),
                                ink::accent,
                                ink::accent_wash,
                            )),
                    )
                    .child(path(format!(
                        "id={} · base={} · auth={}",
                        drv.provider_id, drv.default_base_url, drv.auth_mode
                    ))),
            );
        }
        col = col.child(drivers);
    }

    col
}

/// Resolves the canonical remote `package_ref` (`<pkg>` for `alan-official`,
/// `<tap>/<pkg>` for third-party Taps) used when requesting an upgrade for an installed package.
pub(super) fn resolve_upgrade_ref(
    pkg: &InstalledPackageView,
    lock_entry: Option<&super::phase2_types::PackageLockEntryDoc>,
) -> Option<String> {
    lock_entry
        .and_then(|l| l.package_ref.clone())
        .filter(|r| !r.is_empty())
        .or_else(|| {
            pkg.provenance.tap.as_deref().map(|tap| {
                if tap == super::phase2_types::OFFICIAL_TAP_ALIAS {
                    pkg.id.clone()
                } else {
                    let prefix = format!("{tap}-");
                    let raw = pkg.id.strip_prefix(&prefix).unwrap_or(&pkg.id);
                    format!("{tap}/{raw}")
                }
            })
        })
}

fn short_hash(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= 14 {
        trimmed.to_string()
    } else {
        trimmed.chars().take(14).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quartermaster::types::{
        PackageBindingDoc, PackageManifestDoc, QuartermasterOp, QuartermasterUpdate,
    };
    use crate::worker::Intent;

    fn mk_pkg(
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
    fn binding_edits_serialize_while_mutating_and_until_refresh_settles() {
        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (render_inspector(store), store)
        });

        harness.with_agent(move |_| {
            let mut rx = store.record_intents();
            let host =
                crate::agent_bridge::tests::mock_live_instance("boot-ser", "/agent/1", "/agent/1");
            store.instances.set(vec![host]);
            store.select_instance("boot-ser");
            store.open_quartermaster();
            let seq1 = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-ser".into(),
                request_seq: seq1,
                packages: vec![mk_pkg(
                    "github",
                    BindingMode::Active,
                    MountAccess::ReadWrite,
                    true,
                )],
            });
            while rx.try_recv().is_ok() {}

            // 1. Click `ReadOnly` (from Active + ReadWrite + allow_network: true).
            store.set_quartermaster_binding(
                "github".into(),
                BindingMode::Active,
                MountAccess::ReadOnly,
                true,
            );
            assert!(store.quartermaster.with_untracked(|qm| qm.mutating));
            match rx.try_recv().expect("first SetBinding intent") {
                Intent::Quartermaster(qm) => match qm.op {
                    QuartermasterOp::SetBinding {
                        access,
                        allow_network,
                        ..
                    } => {
                        assert_eq!(access, MountAccess::ReadOnly);
                        assert!(allow_network);
                    }
                    other => panic!("expected SetBinding, got {other:?}"),
                },
                other => panic!("expected Quartermaster intent, got {other:?}"),
            }

            // 2. Overlapping click `Confined` with stale captured `ReadWrite` BEFORE OpResult is ignored.
            store.set_quartermaster_binding(
                "github".into(),
                BindingMode::Active,
                MountAccess::ReadWrite,
                false,
            );
            assert!(
                rx.try_recv().is_err(),
                "overlapping SetBinding before OpResult must be ignored"
            );

            // 3. `OpResult { ok: true, refresh: true }` triggers Refresh and KEEPS `mutating == true`.
            store.apply_quartermaster_update(QuartermasterUpdate::OpResult {
                key: "boot-ser".into(),
                ok: true,
                message: "Saved `github` configuration".into(),
                installed_ids: Vec::new(),
                refresh: true,
            });
            assert!(
                store.quartermaster.with_untracked(|qm| qm.mutating),
                "mutating must remain true until follow-up PackagesLoaded settles"
            );
            assert!(matches!(
                rx.try_recv().expect("follow-up Refresh intent"),
                Intent::Quartermaster(qm) if matches!(qm.op, QuartermasterOp::Refresh { .. })
            ));

            // 4. Overlapping click `Confined` with stale `ReadWrite` BETWEEN OpResult & PackagesLoaded is STILL ignored.
            store.set_quartermaster_binding(
                "github".into(),
                BindingMode::Active,
                MountAccess::ReadWrite,
                false,
            );
            assert!(
                rx.try_recv().is_err(),
                "overlapping SetBinding between OpResult and PackagesLoaded must be ignored"
            );

            // 5. Follow-up `PackagesLoaded` settles with updated `ReadOnly` -> clears `mutating` and allows next edit.
            let seq2 = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
            store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
                key: "boot-ser".into(),
                request_seq: seq2,
                packages: vec![mk_pkg(
                    "github",
                    BindingMode::Active,
                    MountAccess::ReadOnly,
                    true,
                )],
            });
            assert!(!store.quartermaster.with_untracked(|qm| qm.mutating));

            store.set_quartermaster_binding(
                "github".into(),
                BindingMode::Active,
                MountAccess::ReadOnly,
                false,
            );
            match rx.try_recv().expect("second serialized SetBinding intent") {
                Intent::Quartermaster(qm) => match qm.op {
                    QuartermasterOp::SetBinding {
                        access,
                        allow_network,
                        ..
                    } => {
                        assert_eq!(access, MountAccess::ReadOnly);
                        assert!(!allow_network);
                    }
                    other => panic!("expected SetBinding, got {other:?}"),
                },
                other => panic!("expected Quartermaster intent, got {other:?}"),
            }

            // Failed OpResult without refresh clears `mutating` cleanly.
            store.apply_quartermaster_update(QuartermasterUpdate::OpResult {
                key: "boot-ser".into(),
                ok: false,
                message: "rejected".into(),
                installed_ids: Vec::new(),
                refresh: false,
            });
            assert!(!store.quartermaster.with_untracked(|qm| qm.mutating));
        });
        harness.flush_tasks();
    }
}
