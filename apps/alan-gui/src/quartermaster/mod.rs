//! First-class `Quartermaster` Desktop Tile (`Target::Quartermaster`, Acme tag `/mnt/package`).
//!
//! Pure `aP` client over `/mnt/package` (`installed/<pkg>/*`, `ctl`, `events`) with unified
//! facet filtering, built-in `/man` & `--help` viewer, adjacent `Namespace` jump, explicit
//! `Catalog|Manuals|Active` + `ReadOnly|ReadWrite` + `network_domains` grants, Host Store
//! stdin secret binding, and confirmation-gated `alan.quartermaster.*` Channel A controls.

pub(crate) mod ap_client;
mod discover;
mod inspector;
mod install;
mod list;
mod phase2_store;
pub mod phase2_types;
pub(crate) mod remote_client;
mod review;
mod staging;
pub(crate) mod store;
pub mod types;

#[cfg(test)]
mod phase2_tests;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, ComponentDescriptor, OffPageDescriptor};
use nsh_ui_sdk::{
    AgentChoice, AgentScope, DialogParts, DialogPartsConfig, InputPartsConfig, SelectPartsConfig,
    register_control, use_dialog_parts, use_input_parts, use_part, use_revealed_scope_unit,
    use_select_parts, with_agent_scope,
};
use serde_json::{Value, json};

use crate::agent_bridge::{base_state, ids};
use crate::components::*;
use crate::state::Store;

pub use phase2_types::{
    CapabilityDiffDto, ManualFileDiffDto, OFFICIAL_TAP_ALIAS, PackageLockDoc, PackageLockEntryDoc,
    QuartermasterPhase2Op, QuartermasterPhase2State, QuartermasterPhase2Update,
    QuartermasterSection, QuartermasterYieldMeta, RunnerPinningNoteDto, StagedPackageReviewDto,
    TapIndexDoc, TapIndexPackageEntry, TapMetaDoc, TapSearchHit, TapStatusDoc, TapView,
};
pub use types::{
    BindingMode, FacetFilter, InstallSourceTab, InstalledPackageView, MountAccess,
    PACKAGE_MOUNT_PATH, PackageBindingDoc, PackageEventDoc, PackageManifestDoc,
    PackageProvenanceDoc, PackageStatusDoc, QuartermasterIntent, QuartermasterOp,
    QuartermasterState, QuartermasterUpdate, SecretReadinessDto, StagePreviewItem,
};

/// Registers `alan.quartermaster.*` semantic Channel A controls (`use_dialog_parts` +
/// revealed scope with two-phase `confirmToken` gates on all mutating package operations
/// and `.secret(true)` redaction on secret and `mcp.json` inputs).
pub(crate) fn register_controls(store: Store) {
    let off_page = vec![
        OffPageDescriptor::new("select")
            .id(ids::QUARTERMASTER_SECTION)
            .label("Quartermaster View Section")
            .closed(true)
            .items(QuartermasterSection::agent_items())
            .actions(["setValue"]),
        OffPageDescriptor::new("select")
            .id(ids::QUARTERMASTER_FILTER)
            .label("Quartermaster Facet Filter")
            .closed(true)
            .items(FacetFilter::agent_items())
            .actions(["setValue"]),
        OffPageDescriptor::new("input")
            .id(ids::QUARTERMASTER_MCP_JSON_INPUT)
            .label("Quartermaster mcp.json Input")
            .secret(true)
            .actions(["setValue", "clear"]),
        OffPageDescriptor::new("input")
            .id(ids::QUARTERMASTER_SECRET_INPUT)
            .label("Quartermaster Host Store Secret Input")
            .secret(true)
            .actions(["setValue", "clear"]),
        OffPageDescriptor::new("button")
            .id(ids::QUARTERMASTER_INSTALL)
            .label("Quartermaster Install / Import")
            .confirm("Install or import a Quartermaster package into Catalog?")
            .actions([
                "install_dir",
                "import_mcp_json",
                "stage_dir",
                "stage_mcp_json",
            ]),
        OffPageDescriptor::new("button")
            .id(ids::QUARTERMASTER_BINDING)
            .label("Quartermaster Package Binding")
            .confirm("Modify Quartermaster package binding or grants?")
            .actions(["set_binding", "enable", "disable"]),
        OffPageDescriptor::new("button")
            .id(ids::QUARTERMASTER_UNINSTALL)
            .label("Quartermaster Uninstall Package")
            .confirm("Uninstall the referenced Quartermaster package?")
            .actions(["press"]),
        OffPageDescriptor::new("button")
            .id(ids::QUARTERMASTER_SECRET)
            .label("Quartermaster Host Store Secret")
            .confirm("Update Host Store secret for the referenced credential?")
            .actions(["set_secret"]),
        OffPageDescriptor::new("button")
            .id(ids::QUARTERMASTER_TAP)
            .label("Quartermaster Signed Tap Management")
            .confirm("Modify or trust a signed Quartermaster Tap?")
            .actions(["tap_add", "approve_tap_tofu", "tap_sync", "tap_remove"]),
        OffPageDescriptor::new("button")
            .id(ids::QUARTERMASTER_REVIEW)
            .label("Quartermaster Staged & Upgrade Review")
            .confirm("Commit, approve, or reject a staged remote package or held upgrade?")
            .actions([
                "stage_remote",
                "approve_staged",
                "reject_staged",
                "approve_upgrade",
                "reject_upgrade",
                "verify_lock",
                "sync_locked",
            ]),
    ];

    let _ = use_dialog_parts(
        DialogPartsConfig::new(
            ids::QUARTERMASTER_OPEN,
            "Quartermaster",
            store.quartermaster_open,
            move |open| {
                if open {
                    store.open_quartermaster();
                } else {
                    store.close_quartermaster();
                }
            },
        )
        .close_on_backdrop(false)
        .section("Quartermaster")
        .off_page(off_page),
    );

    use_revealed_scope_unit(
        move || store.quartermaster_open.get(),
        move || {
            let _ = use_select_parts(
                SelectPartsConfig::new(
                    ids::QUARTERMASTER_SECTION,
                    "Quartermaster View Section",
                    QuartermasterSection::agent_items(),
                    move || {
                        Some(
                            untracked(|| store.quartermaster.try_get())
                                .map(|qm| qm.phase2.section.to_wire().to_string())
                                .unwrap_or_else(|| "installed".into()),
                        )
                    },
                    move |raw| {
                        let next = QuartermasterSection::from_wire(raw)
                            .ok_or_else(|| format!("unknown quartermaster section `{raw}`"))?;
                        store.set_quartermaster_section(next);
                        Ok(())
                    },
                )
                .section("Quartermaster")
                .reveal_by(ids::QUARTERMASTER_OPEN, true),
            );

            let _ = use_select_parts(
                SelectPartsConfig::new(
                    ids::QUARTERMASTER_FILTER,
                    "Quartermaster Facet Filter",
                    FacetFilter::agent_items(),
                    move || {
                        Some(
                            untracked(|| store.quartermaster.try_get())
                                .map(|qm| qm.filter.to_wire().to_string())
                                .unwrap_or_else(|| "all".into()),
                        )
                    },
                    move |raw| {
                        let next = FacetFilter::from_wire(raw)
                            .ok_or_else(|| format!("unknown facet filter `{raw}`"))?;
                        store.set_quartermaster_filter(next);
                        Ok(())
                    },
                )
                .section("Quartermaster")
                .reveal_by(ids::QUARTERMASTER_OPEN, true),
            );

            let _ = use_input_parts(
                InputPartsConfig::new(
                    ids::QUARTERMASTER_MCP_JSON_INPUT,
                    "Quartermaster mcp.json Input",
                    move || {
                        untracked(|| store.quartermaster.try_get())
                            .map(|qm| qm.mcp_json_draft)
                            .unwrap_or_default()
                    },
                    move |next| {
                        store.quartermaster.update(|qm| {
                            qm.mcp_json_draft = next.to_string();
                            qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
                        });
                        Ok(())
                    },
                )
                .secret(true)
                .section("Quartermaster")
                .reveal_by(ids::QUARTERMASTER_OPEN, true)
                .on_clear(move || {
                    store.quartermaster.update(|qm| {
                        qm.mcp_json_draft.clear();
                        qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
                    });
                    Ok(())
                }),
            );

            let _ = use_input_parts(
                InputPartsConfig::new(
                    ids::QUARTERMASTER_SECRET_INPUT,
                    "Quartermaster Host Store Secret Input",
                    move || {
                        untracked(|| store.quartermaster.try_get())
                            .map(|qm| qm.secret_draft)
                            .unwrap_or_default()
                    },
                    move |next| {
                        store
                            .quartermaster
                            .update(|qm| qm.secret_draft = next.to_string());
                        Ok(())
                    },
                )
                .secret(true)
                .section("Quartermaster")
                .reveal_by(ids::QUARTERMASTER_OPEN, true)
                .on_clear(move || {
                    store.quartermaster.update(|qm| qm.secret_draft.clear());
                    Ok(())
                }),
            );

            with_agent_scope(
                AgentScope::section("Quartermaster").reveal_by(ids::QUARTERMASTER_OPEN, true),
                || {
                    register_control(
                        ComponentDescriptor::new("button")
                            .id(ids::QUARTERMASTER_INSTALL)
                            .label("Quartermaster Install / Import")
                            .confirm("Install or import a Quartermaster package into Catalog?")
                            .state_fn(move || {
                                let mut map = base_state(ids::QUARTERMASTER_INSTALL);
                                untracked(|| {
                                    store.quartermaster.with(|qm| {
                                        map.insert(
                                            "package_count".into(),
                                            json!(qm.packages.len()),
                                        );
                                        map.insert("install_open".into(), json!(qm.install_open));
                                    });
                                });
                                map
                            })
                            .action_with_context("stage_dir", move |ctx, args| {
                                let Some(dir) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error(
                                        "expected local directory path".into(),
                                    );
                                };
                                let name = args.get(1).and_then(Value::as_str).map(String::from);
                                store.stage_quartermaster_dir(PathBuf::from(dir), name);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("install_dir", move |ctx, args| {
                                let Some(dir) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error(
                                        "expected local directory path".into(),
                                    );
                                };
                                let name = args.get(1).and_then(Value::as_str).map(String::from);
                                store.install_quartermaster_dir(PathBuf::from(dir), name);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("stage_mcp_json", move |ctx, args| {
                                let Some(raw) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected mcp.json string".into());
                                };
                                let allow_net =
                                    args.get(1).and_then(Value::as_bool).unwrap_or(false);
                                if let Err(err) = ap_client::preview_mcp_json_local(raw) {
                                    return ActionOutcome::Error(format!("{err:#}"));
                                }
                                store.stage_quartermaster_mcp_json(raw.to_string(), allow_net);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("import_mcp_json", move |ctx, args| {
                                let Some(raw) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected mcp.json string".into());
                                };
                                let allow_net =
                                    args.get(1).and_then(Value::as_bool).unwrap_or(false);
                                if let Err(err) = ap_client::preview_mcp_json_local(raw) {
                                    return ActionOutcome::Error(format!("{err:#}"));
                                }
                                store.import_quartermaster_mcp_json(raw.to_string(), allow_net);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            }),
                    );

                    register_control(
                        ComponentDescriptor::new("button")
                            .id(ids::QUARTERMASTER_BINDING)
                            .label("Quartermaster Package Binding")
                            .confirm("Modify Quartermaster package binding or grants?")
                            .state_fn(move || {
                                let mut map = base_state(ids::QUARTERMASTER_BINDING);
                                untracked(|| {
                                    store.quartermaster.with(|qm| {
                                        map.insert("selected_id".into(), json!(qm.selected_id));
                                        map.insert(
                                            "selected_mode".into(),
                                            json!(qm.selected_package().and_then(|p| {
                                                p.binding_known()
                                                    .then_some(p.binding.mode.as_wire())
                                            })),
                                        );
                                        map.insert(
                                            "selected_binding_known".into(),
                                            json!(
                                                qm.selected_package()
                                                    .map(InstalledPackageView::binding_known)
                                            ),
                                        );
                                        map.insert(
                                            "selected_binding_error".into(),
                                            json!(
                                                qm.selected_package()
                                                    .and_then(|p| { p.binding_error.as_deref() })
                                            ),
                                        );
                                    });
                                });
                                map
                            })
                            .action_with_context("set_binding", move |ctx, args| {
                                let Some(pkg_id) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected package_id".into());
                                };
                                let Some(mode_raw) = args.get(1).and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected binding mode".into());
                                };
                                let Some(mode) = BindingMode::from_wire(mode_raw) else {
                                    return ActionOutcome::Error(format!(
                                        "unknown binding mode `{mode_raw}`"
                                    ));
                                };
                                if store.quartermaster.with_untracked(|qm| {
                                    qm.packages
                                        .iter()
                                        .find(|p| p.id == pkg_id)
                                        .is_some_and(|p| !p.binding_known())
                                }) {
                                    return ActionOutcome::Error(
                                        "Binding status unreadable — refresh before editing".into(),
                                    );
                                }
                                let access = args
                                    .get(2)
                                    .and_then(Value::as_str)
                                    .and_then(MountAccess::from_wire)
                                    .unwrap_or(MountAccess::ReadOnly);
                                let allow_net =
                                    args.get(3).and_then(Value::as_bool).unwrap_or(false);
                                store.set_quartermaster_binding(
                                    pkg_id.to_string(),
                                    mode,
                                    access,
                                    allow_net,
                                );
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("enable", move |ctx, args| {
                                let Some(pkg_id) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected package_id".into());
                                };
                                if store.quartermaster.with_untracked(|qm| {
                                    qm.packages
                                        .iter()
                                        .find(|p| p.id == pkg_id)
                                        .is_some_and(|p| !p.binding_known())
                                }) {
                                    return ActionOutcome::Error(
                                        "Binding status unreadable — refresh before editing".into(),
                                    );
                                }
                                store.set_quartermaster_binding(
                                    pkg_id.to_string(),
                                    BindingMode::Active,
                                    MountAccess::ReadOnly,
                                    false,
                                );
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("disable", move |ctx, args| {
                                let Some(pkg_id) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected package_id".into());
                                };
                                if store.quartermaster.with_untracked(|qm| {
                                    qm.packages
                                        .iter()
                                        .find(|p| p.id == pkg_id)
                                        .is_some_and(|p| !p.binding_known())
                                }) {
                                    return ActionOutcome::Error(
                                        "Binding status unreadable — refresh before editing".into(),
                                    );
                                }
                                store.set_quartermaster_binding(
                                    pkg_id.to_string(),
                                    BindingMode::Catalog,
                                    MountAccess::ReadOnly,
                                    false,
                                );
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            }),
                    );

                    register_control(
                        ComponentDescriptor::new("button")
                            .id(ids::QUARTERMASTER_UNINSTALL)
                            .label("Quartermaster Uninstall Package")
                            .confirm("Uninstall the referenced Quartermaster package?")
                            .state_fn(move || base_state(ids::QUARTERMASTER_UNINSTALL))
                            .action_with_context("press", move |ctx, args| {
                                let Some(pkg_id) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error(
                                        "expected explicit package_id".into(),
                                    );
                                };
                                store.uninstall_quartermaster_package(pkg_id.to_string());
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            }),
                    );

                    register_control(
                        ComponentDescriptor::new("button")
                            .id(ids::QUARTERMASTER_SECRET)
                            .label("Quartermaster Host Store Secret")
                            .confirm("Update Host Store secret for the referenced credential?")
                            .state_fn(move || base_state(ids::QUARTERMASTER_SECRET))
                            .action_with_context("set_secret", move |ctx, args| {
                                let Some(cred_id) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected credential_id".into());
                                };
                                if let Err(err) = ap_client::validate_credential_id(cred_id) {
                                    return ActionOutcome::Error(format!("{err:#}"));
                                }
                                let draft = store
                                    .quartermaster
                                    .with_untracked(|qm| qm.secret_draft.clone());
                                if draft.trim().is_empty() {
                                    return ActionOutcome::Error(
                                        "enter secret value in Quartermaster secret input first"
                                            .into(),
                                    );
                                }
                                store.save_quartermaster_secret(cred_id.to_string(), draft);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            }),
                    );

                    register_control(
                        ComponentDescriptor::new("button")
                            .id(ids::QUARTERMASTER_TAP)
                            .label("Quartermaster Signed Tap Management")
                            .confirm("Modify or trust a signed Quartermaster Tap?")
                            .state_fn(move || {
                                let mut map = base_state(ids::QUARTERMASTER_TAP);
                                untracked(|| {
                                    store.quartermaster.with(|qm| {
                                        map.insert("tap_count".into(), json!(qm.phase2.taps.len()));
                                        map.insert(
                                            "pending_tofu".into(),
                                            json!(
                                                qm.phase2
                                                    .active_tofu_tap()
                                                    .map(|m| m.alias.clone())
                                            ),
                                        );
                                    });
                                });
                                map
                            })
                            .action_with_context("tap_add", move |ctx, args| {
                                let Some(alias) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected tap alias".into());
                                };
                                let Some(url) = args.get(1).and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected tap URL".into());
                                };
                                let fp = args.get(2).and_then(Value::as_str).map(String::from);
                                store.add_quartermaster_tap(alias.into(), url.into(), fp);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("approve_tap_tofu", move |ctx, args| {
                                let Some(alias) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected tap alias".into());
                                };
                                let Some(fp) = args.get(1).and_then(Value::as_str) else {
                                    return ActionOutcome::Error(
                                        "expected expected_fingerprint".into(),
                                    );
                                };
                                store.approve_quartermaster_tap_tofu(alias.into(), fp.into());
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("tap_sync", move |ctx, args| {
                                let alias = args.first().and_then(Value::as_str).map(String::from);
                                store.sync_quartermaster_tap(alias);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("tap_remove", move |ctx, args| {
                                let Some(alias) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected tap alias".into());
                                };
                                store.remove_quartermaster_tap(alias.into());
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            }),
                    );

                    register_control(
                        ComponentDescriptor::new("button")
                            .id(ids::QUARTERMASTER_REVIEW)
                            .label("Quartermaster Staged & Upgrade Review")
                            .confirm(
                                "Commit, approve, or reject a staged remote package or held upgrade?",
                            )
                            .state_fn(move || {
                                let mut map = base_state(ids::QUARTERMASTER_REVIEW);
                                untracked(|| {
                                    store.quartermaster.with(|qm| {
                                        map.insert(
                                            "pending_reviews".into(),
                                            json!(qm.phase2.staged_reviews.len()),
                                        );
                                        map.insert(
                                            "selected_review_id".into(),
                                            json!(qm.phase2.selected_review_id),
                                        );
                                    });
                                });
                                map
                            })
                            .action_with_context("stage_remote", move |ctx, args| {
                                let Some(pkg_ref) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected package_ref".into());
                                };
                                let req_by =
                                    args.get(1).and_then(Value::as_str).unwrap_or("operator");
                                store.stage_quartermaster_remote(pkg_ref.into(), req_by);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("approve_staged", move |ctx, args| {
                                let Some(sid) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected staged_id".into());
                                };
                                let sha = args.get(1).and_then(Value::as_str).map(String::from);
                                store.approve_quartermaster_staged(sid.into(), sha);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("reject_staged", move |ctx, args| {
                                let Some(sid) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected staged_id".into());
                                };
                                store.reject_quartermaster_staged(sid.into());
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("approve_upgrade", move |ctx, args| {
                                let Some(pkg_id) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected package_id".into());
                                };
                                let sid = args.get(1).and_then(Value::as_str).map(String::from);
                                let sha = args.get(2).and_then(Value::as_str).map(String::from);
                                store.approve_quartermaster_upgrade(pkg_id.into(), sid, sha);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("reject_upgrade", move |ctx, args| {
                                let Some(pkg_id) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected package_id".into());
                                };
                                let sid = args.get(1).and_then(Value::as_str).map(String::from);
                                store.reject_quartermaster_upgrade(pkg_id.into(), sid);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("verify_lock", move |ctx, _| {
                                store.verify_quartermaster_lock();
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("sync_locked", move |ctx, _| {
                                store.sync_quartermaster_locked();
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            }),
                    );
                },
            );
        },
    );
}

/// Renders the `Quartermaster` (`/mnt/package`) Desktop Tile body.
pub fn render(store: Store) -> View {
    let dialog = use_part::<DialogParts>(ids::QUARTERMASTER_OPEN);

    let mut nav_bar = segmented_bar();
    for section_tab in QuartermasterSection::ALL {
        nav_bar = nav_bar.child(segment(
            move || {
                if section_tab == QuartermasterSection::Reviews {
                    let count = store
                        .quartermaster
                        .with(|qm| qm.phase2.staged_reviews.len());
                    if count > 0 {
                        format!("Reviews ({count})")
                    } else {
                        "Reviews".to_string()
                    }
                } else if section_tab == QuartermasterSection::Taps {
                    let pending = store
                        .quartermaster
                        .with(|qm| qm.phase2.active_tofu_tap().is_some());
                    if pending {
                        "Taps · TOFU".to_string()
                    } else {
                        "Taps & Lock".to_string()
                    }
                } else {
                    section_tab.label().to_string()
                }
            },
            move || {
                store
                    .quartermaster
                    .with(|qm| qm.phase2.section == section_tab)
            },
            move || store.set_quartermaster_section(section_tab),
        ));
    }

    let header = row()
        .h(px(42.0))
        .px(px(14.0))
        .gap(px(10.0))
        .bg(ink::window)
        .child(
            row()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(8.0))
                .child(title("Quartermaster"))
                .child(path(PACKAGE_MOUNT_PATH))
                .child(when(
                    move || store.quartermaster.with(|qm| qm.loading || qm.mutating),
                    || caption("Syncing…"),
                )),
        )
        .child(nav_bar)
        .child(button_sized(
            "Refresh",
            Tone::Quiet,
            BtnSize::Xs,
            move || {
                store.refresh_quartermaster_preserving_live_bound();
            },
        ))
        .child(button_sized(
            move || {
                if store.quartermaster.with(|qm| {
                    qm.phase2.section == QuartermasterSection::Installed && qm.install_open
                }) {
                    "Inspector"
                } else {
                    "+ Install / Import"
                }
            },
            Tone::Primary,
            BtnSize::Xs,
            move || {
                let open = store.quartermaster.with_untracked(|qm| {
                    qm.phase2.section == QuartermasterSection::Installed && qm.install_open
                });
                if open {
                    store.quartermaster.update(|qm| qm.install_open = false);
                } else {
                    store.set_quartermaster_section(QuartermasterSection::Installed);
                    store.open_quartermaster_install(InstallSourceTab::LocalDir);
                }
            },
        ));

    let error_banner = when(
        move || store.quartermaster.with(|qm| qm.error.is_some()),
        move || {
            row()
                .w_full()
                .px(px(14.0))
                .py(px(8.0))
                .bg(ink::danger_wash)
                .child(
                    small(move || {
                        store
                            .quartermaster
                            .with(|qm| qm.error.clone().unwrap_or_default())
                    })
                    .text_color(ink::danger)
                    .flex_1(),
                )
                .child(button_sized("Retry", Tone::Plain, BtnSize::Xs, move || {
                    store.refresh_quartermaster_preserving_live_bound();
                }))
        },
    );

    let active_body = view()
        .flex()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(when(
            move || {
                store
                    .quartermaster
                    .with(|qm| qm.phase2.section == QuartermasterSection::Installed)
            },
            move || {
                let right_pane = view()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(when(
                        move || store.quartermaster.with(|qm| qm.install_open),
                        move || install::render_install(store),
                    ))
                    .child(when(
                        move || store.quartermaster.with(|qm| !qm.install_open),
                        move || inspector::render_inspector(store),
                    ));
                view()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(list::render_list(store))
                    .child(divider_v())
                    .child(right_pane)
            },
        ))
        .child(when(
            move || {
                store
                    .quartermaster
                    .with(|qm| qm.phase2.section == QuartermasterSection::Discover)
            },
            move || discover::render_discover(store),
        ))
        .child(when(
            move || {
                store
                    .quartermaster
                    .with(|qm| qm.phase2.section == QuartermasterSection::Taps)
            },
            move || discover::render_taps_and_lock(store),
        ))
        .child(when(
            move || {
                store
                    .quartermaster
                    .with(|qm| qm.phase2.section == QuartermasterSection::Reviews)
            },
            move || review::render_reviews(store),
        ));

    let mut root = column()
        .gap(px(0.0))
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(header)
        .child(divider_h())
        .child(error_banner)
        .child(active_body);

    if let Some(d) = &dialog {
        (root, _) = d.bind_content(root);
    }
    root
}

#[cfg(test)]
mod inspector_serialization_tests {
    use super::*;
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
            (inspector::render_inspector(store), store)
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
