//! Settings → Workstation (`ADR-0073` Phase B, Task 3.1): placement switcher
//! (Local Host-Native vs Local VM Workstation), live VM substrate/disk/snapshot status,
//! and confirmation-gated `boot`, `stop`, `snapshot`, `rollback`, and `reset` controls.

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, ComponentDescriptor, OffPageDescriptor};
use nsh_ui_sdk::{
    AgentChoice, AgentScope, InputParts, InputPartsConfig, SelectPartsConfig, StatusPartsConfig,
    register_control, use_input_parts, use_part, use_select_parts, use_status_parts,
    with_agent_scope,
};
use serde_json::{Value, json};

use crate::agent_bridge::{base_state, ids};
use crate::components::*;
use crate::state::Store;
use crate::workstation::{
    WorkstationLifecycleState, WorkstationPlacement, WorkstationSnapshotRecord, format_bytes,
};

use super::{page_header, page_shell, pill_tag, section_head, setting_row, status_pill};

fn warn_pill(label: impl IntoReactive<SharedString>) -> View {
    tag_toned(label, ink::wait, ink::warn_wash)
}

fn danger_pill(label: impl IntoReactive<SharedString>) -> View {
    tag_toned(label, ink::danger, ink::danger_wash)
}

/// Off-page descriptors published when Settings dialog is closed.
pub(super) fn off_page_descriptors() -> Vec<OffPageDescriptor> {
    vec![
        OffPageDescriptor::new("status")
            .id(ids::SETTINGS_WORKSTATION_STATUS)
            .label("Workstation Status"),
        OffPageDescriptor::new("select")
            .id(ids::SETTINGS_WORKSTATION_PLACEMENT)
            .label("Workstation Placement")
            .items(WorkstationPlacement::agent_items())
            .actions(["setValue"]),
        OffPageDescriptor::new("input")
            .id(ids::SETTINGS_WORKSTATION_SNAPSHOT_ID)
            .label("Workstation Snapshot ID")
            .actions(["setValue", "clear"]),
        OffPageDescriptor::new("button")
            .id(ids::SETTINGS_WORKSTATION_ACTIONS)
            .label("Workstation VM Controls")
            .confirm("Modify Local VM Workstation lifecycle or disk state?")
            .actions([
                "refresh", "boot", "stop", "attach", "snapshot", "rollback", "reset", "cancel",
            ]),
    ]
}

/// Register revealed `nsh-agent/0.3` semantic controls inside Settings → Workstation.
pub(super) fn register_controls(store: Store) {
    let _ = use_status_parts(
        StatusPartsConfig::new(
            ids::SETTINGS_WORKSTATION_STATUS,
            "Workstation Status",
            move || {
                untracked(|| {
                    let mut map = base_state(ids::SETTINGS_WORKSTATION_STATUS);
                    store.workstation.with(|w| {
                        map.insert("placement".into(), json!(w.placement.to_wire()));
                        map.insert("name".into(), json!(w.workstation_name));
                        map.insert("busy".into(), json!(w.is_busy()));
                        map.insert(
                            "in_flight_op".into(),
                            w.in_flight.map_or(Value::Null, |f| json!(f.op.wire())),
                        );
                        map.insert(
                            "fail_closed_blocked".into(),
                            json!(w.is_fail_closed_blocked()),
                        );
                        if let Some(st) = &w.status {
                            map.insert("state".into(), json!(st.state.wire()));
                            map.insert("backend".into(), json!(st.backend.wire()));
                            map.insert("backend_available".into(), json!(st.backend_available));
                            map.insert("backend_detail".into(), json!(st.backend_detail));
                            map.insert("provisioned".into(), json!(st.provisioned));
                            map.insert("snapshot_count".into(), json!(st.snapshots.len()));
                            map.insert(
                                "last_snapshot".into(),
                                st.last_snapshot.as_ref().map_or(Value::Null, |s| json!(s)),
                            );
                            map.insert(
                                "host_projection_enabled".into(),
                                json!(st.host_projection_enabled),
                            );
                            map.insert(
                                "disk_image_allocated_bytes".into(),
                                json!(st.disk_image_allocated_bytes),
                            );
                            map.insert(
                                "disk_image_logical_bytes".into(),
                                json!(st.disk_image_logical_bytes),
                            );
                            map.insert("personal_data_bytes".into(), json!(st.personal_data_bytes));
                        } else {
                            map.insert("state".into(), Value::Null);
                            map.insert("backend_available".into(), Value::Null);
                            map.insert("snapshot_count".into(), json!(0));
                        }
                        map.insert(
                            "last_error".into(),
                            w.last_error.as_ref().map_or(Value::Null, |e| json!(e)),
                        );
                    });
                    map
                })
            },
        )
        .section("Settings")
        .reveal_by(ids::SETTINGS_OPEN, true),
    );

    let _ = use_select_parts(
        SelectPartsConfig::new(
            ids::SETTINGS_WORKSTATION_PLACEMENT,
            "Workstation Placement",
            WorkstationPlacement::agent_items(),
            move || {
                Some(
                    untracked(|| store.workstation.try_get())
                        .map(|w| w.placement.to_wire().to_string())
                        .unwrap_or_else(|| "local_host_native".to_string()),
                )
            },
            move |raw| {
                let Some(next) = WorkstationPlacement::from_wire(raw) else {
                    return Err(format!("unknown workstation placement `{raw}`"));
                };
                store.select_workstation_placement(next);
                Ok(())
            },
        )
        .section("Settings")
        .reveal_by(ids::SETTINGS_OPEN, true),
    );

    let _ = use_input_parts(
        InputPartsConfig::new(
            ids::SETTINGS_WORKSTATION_SNAPSHOT_ID,
            "Workstation Snapshot ID",
            move || {
                untracked(|| store.workstation.try_get())
                    .map(|w| w.snapshot_id_draft)
                    .unwrap_or_default()
            },
            move |next| {
                store
                    .workstation
                    .update(|w| w.snapshot_id_draft = next.to_string());
                Ok(())
            },
        )
        .section("Settings")
        .reveal_by(ids::SETTINGS_OPEN, true)
        .on_clear(move || {
            store.workstation.update(|w| w.snapshot_id_draft.clear());
            Ok(())
        }),
    );

    let _ = with_agent_scope(
        AgentScope::section("Settings").reveal_by(ids::SETTINGS_OPEN, true),
        || {
            register_control(
                ComponentDescriptor::new("button")
                    .id(ids::SETTINGS_WORKSTATION_ACTIONS)
                    .label("Workstation VM Controls")
                    .confirm("Modify Local VM Workstation lifecycle or disk state?")
                    .state_fn(move || {
                        let mut map = base_state(ids::SETTINGS_WORKSTATION_ACTIONS);
                        untracked(|| {
                            store.workstation.with(|w| {
                                map.insert("placement".into(), json!(w.placement.to_wire()));
                                map.insert("busy".into(), json!(w.is_busy()));
                                map.insert("vm_running".into(), json!(w.is_vm_running()));
                            });
                        });
                        map
                    })
                    .action_with_context("refresh", move |ctx, _| {
                        store.refresh_workstation_status();
                        ctx.emit_commit();
                        ActionOutcome::Ok
                    })
                    .action_with_context("boot", move |ctx, _| {
                        if let Err(err) = store.workstation.with_untracked(|w| w.validate_boot()) {
                            store
                                .workstation
                                .update(|w| w.last_error = Some(err.clone()));
                            return ActionOutcome::Error(err);
                        }
                        store.boot_workstation_vm();
                        ctx.emit_commit();
                        ActionOutcome::Ok
                    })
                    .action_with_context("stop", move |ctx, _| {
                        store.stop_workstation_vm();
                        ctx.emit_commit();
                        ActionOutcome::Ok
                    })
                    .action_with_context("attach", move |ctx, _| {
                        store.attach_workstation_vm();
                        ctx.emit_commit();
                        ActionOutcome::Ok
                    })
                    .action_with_context("snapshot", move |ctx, args| {
                        let id = args
                            .first()
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                            .unwrap_or_else(|| {
                                store
                                    .workstation
                                    .with_untracked(|w| w.snapshot_id_draft.clone())
                            });
                        let note = args.get(1).and_then(Value::as_str).map(ToString::to_string);
                        if let Err(err) =
                            crate::workstation::validate_identifier("snapshot ID", &id)
                        {
                            return ActionOutcome::Error(err);
                        }
                        store.create_workstation_snapshot(id, note);
                        ctx.emit_commit();
                        ActionOutcome::Ok
                    })
                    .action_with_context("rollback", move |ctx, args| {
                        let Some(id) = args.first().and_then(Value::as_str) else {
                            return ActionOutcome::Error("expected snapshot id".into());
                        };
                        store.request_rollback_workstation_snapshot(id.to_string());
                        ctx.emit_commit();
                        ActionOutcome::Ok
                    })
                    .action_with_context("reset", move |ctx, args| {
                        if let Some(purge) = args.first().and_then(Value::as_bool) {
                            store
                                .workstation
                                .update(|w| w.reset_purge_snapshots = purge);
                        }
                        store.request_reset_workstation_vm();
                        ctx.emit_commit();
                        ActionOutcome::Ok
                    })
                    .action_with_context("cancel", move |ctx, _| {
                        store.cancel_workstation_operation();
                        ctx.emit_commit();
                        ActionOutcome::Ok
                    }),
            )
        },
    );
}

fn snapshot_row(store: Store, record: WorkstationSnapshotRecord, idx: usize) -> View {
    let snap_id = record.id.clone();
    let rollback_id = record.id.clone();
    let backing_label = record.backing.label();
    let detail = format!(
        "{} · {} file(s) · disk {}/{}",
        format_bytes(record.personal_data_bytes),
        record.personal_file_count,
        format_bytes(record.disk_image_allocated_bytes),
        format_bytes(record.disk_image_logical_bytes),
    );
    let note = record.note.clone();

    column()
        .gap(px(0.0))
        .child(when(move || idx > 0, hairline))
        .child(
            row()
                .py(px(10.0))
                .gap(px(10.0))
                .items_center()
                .child(
                    column()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(body(snap_id).font_weight(FontWeight::MEDIUM))
                                .child(pill_tag(backing_label, false)),
                        )
                        .child(path(detail))
                        .child(when(
                            move || note.as_deref().is_some_and(|n| !n.trim().is_empty()),
                            {
                                let n = record.note.unwrap_or_default();
                                move || caption(n.clone())
                            },
                        )),
                )
                .child(button_sized(
                    "Roll Back",
                    Tone::Danger,
                    BtnSize::Xs,
                    move || {
                        store.request_rollback_workstation_snapshot(rollback_id.clone());
                    },
                )),
        )
}

pub fn render(store: Store) -> View {
    let snap_input_parts = use_part::<InputParts>(ids::SETTINGS_WORKSTATION_SNAPSHOT_ID);

    let placement_selector = {
        let mut bar = segmented_bar();
        for target in WorkstationPlacement::ALL {
            bar = bar.child(segment(
                target.label(),
                move || store.workstation.with(|w| w.placement == target),
                move || store.select_workstation_placement(target),
            ));
        }
        bar
    };

    let placement_group = column()
        .gap(px(0.0))
        .child(section_head(
            "Workstation Placement",
            Some("ADR-0073 · Unified aP Host"),
        ))
        .child(setting_row(
            "Execution placement",
            move || {
                store
                    .workstation
                    .with(|w| w.placement.description().to_string())
            },
            placement_selector,
        ))
        .child(dynamic(move || {
            let blocked = store.workstation.with(|w| w.is_fail_closed_blocked());
            if !blocked {
                return view();
            }
            let detail = store.workstation.with(|w| w.unavailable_remediation());
            view().pb(px(10.0)).child(
                card()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .border_color(ink::danger)
                    .bg(ink::danger_wash)
                    .child(
                        row().gap(px(6.0)).child(danger_pill("Fail-Closed")).child(
                            body("Local VM Substrate Unavailable")
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ink::danger),
                        ),
                    )
                    .child(small(detail).text_color(ink::danger))
                    .child(row().gap(px(8.0)).child(button_sized(
                        "Switch to Local Host-Native",
                        Tone::Plain,
                        BtnSize::Xs,
                        move || {
                            store.select_workstation_placement(
                                WorkstationPlacement::LocalHostNative,
                            );
                        },
                    ))),
            )
        }));

    let vm_status_group = column()
        .gap(px(0.0))
        .child(section_head(
            "Local VM Substrate & Lifecycle",
            Some("Dual-volume private disk + RO host projection"),
        ))
        .child(dynamic(move || {
            let (status, in_flight) = store
                .workstation
                .with(|w| (w.status.clone(), w.in_flight));
            let mut pills = row().flex_wrap().gap(px(6.0));
            if let Some(flight) = in_flight {
                pills = pills.child(warn_pill(flight.op.label()));
            }
            match &status {
                Some(st) => {
                    let running = st.state == WorkstationLifecycleState::Running;
                    pills = pills
                        .child(status_pill(st.state.label(), running))
                        .child(if st.backend_available {
                            status_pill(st.backend.label(), true)
                        } else {
                            danger_pill(format!("{} (Unavailable)", st.backend.label()))
                        })
                        .child(pill_tag(
                            format!(
                                "Disk {}/{}",
                                format_bytes(st.disk_image_allocated_bytes),
                                format_bytes(st.disk_image_logical_bytes)
                            ),
                            false,
                        ))
                        .child(pill_tag(
                            format!(
                                "Personal {} ({} files)",
                                format_bytes(st.personal_data_bytes),
                                st.personal_file_count
                            ),
                            false,
                        ));
                    if st.host_projection_enabled {
                        pills = pills.child(pill_tag(
                            format!(
                                "RO Host Guard: {}",
                                st.host_projection_mount
                                    .as_deref()
                                    .unwrap_or("/mnt/workstation")
                            ),
                            true,
                        ));
                    }
                }
                None => {
                    pills = pills.child(pill_tag("Not probed yet", false));
                }
            }

            let detail_line = status
                .as_ref()
                .map(|s| s.backend_detail.clone())
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| {
                    "Click Refresh to probe local Apple Container / KVM virtualization availability."
                        .to_string()
                });
            let running = status
                .as_ref()
                .is_some_and(|s| s.state == WorkstationLifecycleState::Running);
            let available = status.as_ref().is_none_or(|s| s.backend_available);

            let mut actions = row().gap(px(8.0));
            if in_flight.is_some() {
                actions = actions.child(button_sized("Cancel", Tone::Danger, BtnSize::Xs, move || {
                    store.cancel_workstation_operation();
                }));
            } else if running {
                actions = actions
                    .child(button_sized(
                        "Attach aP",
                        Tone::Primary,
                        BtnSize::Xs,
                        move || store.attach_workstation_vm(),
                    ))
                    .child(button_sized("Stop VM", Tone::Plain, BtnSize::Xs, move || {
                        store.stop_workstation_vm();
                    }));
            } else {
                actions = actions.child(button_sized(
                    "Boot VM",
                    if available { Tone::Primary } else { Tone::Plain },
                    BtnSize::Xs,
                    move || store.boot_workstation_vm(),
                ));
            }

            column()
                .py(px(10.0))
                .gap(px(10.0))
                .child(pills)
                .child(small(detail_line))
                .child(actions)
        }))
        .child(hairline())
        .child(setting_row(
            "Guarded RO Host Projection",
            "Optional host directory mounted strictly read-only through the Two-Layer Secret Guard on next VM boot.",
            view()
                .w(px(260.0))
                .h(px(30.0))
                .px(px(10.0))
                .justify_center()
                .rounded(px(R_SM))
                .border_1()
                .border_color(ink::line_strong)
                .bg(ink::well)
                .child(
                    input()
                        .placeholder("Optional path (e.g. /Users/you/code)")
                        .value(move || store.workstation.with(|w| w.host_root_draft.clone()))
                        .on_change(move |v: &str| {
                            store
                                .workstation
                                .update(|w| w.host_root_draft = v.to_string());
                        }),
                ),
        ))
        .child(hairline())
        .child(setting_row(
            "Guest outbound network",
            "Defaults to offline. Enable only when browser or Linux package workflows need outbound network.",
            {
                let mut bar = segmented_bar();
                bar = bar
                    .child(segment(
                        "Offline",
                        move || store.workstation.with(|w| !w.network_enabled),
                        move || store.workstation.update(|w| w.network_enabled = false),
                    ))
                    .child(segment(
                        "Enabled",
                        move || store.workstation.with(|w| w.network_enabled),
                        move || store.workstation.update(|w| w.network_enabled = true),
                    ));
                bar
            },
        ));

    let snapshots_group = column()
        .gap(px(8.0))
        .child(section_head(
            "CoW Snapshots & Rollback",
            Some("Offline atomic private-disk capture"),
        ))
        .child(small(
            "Stop the Local VM before taking a snapshot, rolling back, or resetting. Destructive rollback and reset always ask for confirmation.",
        ))
        .child(
            row()
                .gap(px(8.0))
                .child(
                    view()
                        .flex_1()
                        .h(px(30.0))
                        .px(px(10.0))
                        .justify_center()
                        .rounded(px(R_SM))
                        .border_1()
                        .border_color(ink::line_strong)
                        .bg(ink::well)
                        .child({
                            let inp = input()
                                .placeholder("Snapshot ID (e.g. clean-v1)")
                                .value(move || {
                                    store.workstation.with(|w| w.snapshot_id_draft.clone())
                                })
                                .on_submit(move |v: &str| {
                                    let note = store
                                        .workstation
                                        .with_untracked(|w| w.snapshot_note_draft.clone());
                                    let note = (!note.trim().is_empty()).then_some(note);
                                    store.create_workstation_snapshot(v.to_string(), note);
                                });
                            if let Some(p) = &snap_input_parts {
                                p.bind_text_input(inp)
                            } else {
                                inp.on_change(move |v: &str| {
                                    store
                                        .workstation
                                        .update(|w| w.snapshot_id_draft = v.to_string());
                                })
                            }
                        }),
                )
                .child(button_sized(
                    "Take Snapshot",
                    Tone::Primary,
                    BtnSize::Sm,
                    move || {
                        let (id, note) = store.workstation.with_untracked(|w| {
                            let n = w.snapshot_note_draft.trim();
                            (
                                w.snapshot_id_draft.clone(),
                                (!n.is_empty()).then(|| n.to_string()),
                            )
                        });
                        store.create_workstation_snapshot(id, note);
                    },
                )),
        )
        .child(when(
            move || {
                store
                    .workstation
                    .with(|w| w.status.as_ref().is_none_or(|s| s.snapshots.is_empty()))
            },
            || {
                view().py(px(8.0)).child(small(
                    "No snapshots saved yet. Stop the VM and create a baseline snapshot above.",
                ))
            },
        ))
        .child(each(
            move || {
                store
                    .workstation
                    .with(|w| w.status.as_ref().map(|s| s.snapshots.clone()).unwrap_or_default())
            },
            |snap: &WorkstationSnapshotRecord| snap.id.clone(),
            move |snap, idx| snapshot_row(store, snap.get(), idx.get()),
        ));

    let danger_group = column()
        .gap(px(0.0))
        .child(section_head("Reset Private Disk", Some("Destructive")))
        .child(setting_row(
            "Reset Local VM volume",
            "Rebuilds a fresh sparse private disk. Primary-Mac files outside the VM are never touched.",
            row()
                .gap(px(8.0))
                .items_center()
                .child(button_sized(
                    move || {
                        if store.workstation.with(|w| w.reset_purge_snapshots) {
                            "Purge Snapshots: On"
                        } else {
                            "Purge Snapshots: Off"
                        }
                    },
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
                        store
                            .workstation
                            .update(|w| w.reset_purge_snapshots = !w.reset_purge_snapshots);
                    },
                ))
                .child(button_sized(
                    "Reset Disk…",
                    Tone::Danger,
                    BtnSize::Xs,
                    move || store.request_reset_workstation_vm(),
                )),
        ));

    let error_banner = dynamic(
        move || match store.workstation.with(|w| w.last_error.clone()) {
            Some(err) => card()
                .p(px(12.0))
                .border_color(ink::danger)
                .bg(ink::danger_wash)
                .child(small(err).text_color(ink::danger)),
            None => view(),
        },
    );

    let notice_banner = dynamic(
        move || match store.workstation.with(|w| w.last_notice.clone()) {
            Some(msg) => card().p(px(10.0)).child(small(msg).text_color(ink::muted)),
            None => view(),
        },
    );

    page_shell(
        column()
            .child(page_header(
                "Workstation",
                "Choose Local Host-Native or Local Persistent VM placement and manage VM snapshots.",
                button_sized("Refresh", Tone::Plain, BtnSize::Xs, move || {
                    store.refresh_workstation_status();
                }),
            ))
            .child(error_banner)
            .child(notice_banner)
            .child(placement_group)
            .child(vm_status_group)
            .child(snapshots_group)
            .child(danger_group),
    )
}

/// Top-bar Workstation pill surfaced when Local VM placement is selected.
pub(crate) fn render_top_bar_pill(store: Store) -> View {
    view().child(when(
        move || {
            store
                .workstation
                .with(|w| w.placement == WorkstationPlacement::LocalVm)
        },
        move || {
            let d = store.desktop;
            row()
                .h(px(28.))
                .gap(px(5.))
                .px(px(7.))
                .rounded(px(7.))
                .cursor_pointer()
                .bg(move || {
                    if store.workstation.with(|w| w.is_fail_closed_blocked()) {
                        ink::danger_wash()
                    } else if d.look().klein {
                        d.frame_hover()
                    } else {
                        ink::select()
                    }
                })
                .tooltip(crate::desktop::hint(
                    "Open Workstation placement & VM controls",
                ))
                .on_press(move || {
                    store.open_settings_tab(crate::state::SettingsTab::Workstation);
                })
                .child(status_dot(6., move || {
                    if store.workstation.with(|w| w.is_fail_closed_blocked()) {
                        ink::danger()
                    } else if store.workstation.with(|w| w.is_vm_running()) {
                        ink::run()
                    } else {
                        ink::muted()
                    }
                }))
                .child(styled(
                    move || {
                        store.workstation.with(|w| {
                            if w.is_fail_closed_blocked() {
                                "VM Unavailable".to_string()
                            } else if w.is_vm_running() {
                                "Local VM · Running".to_string()
                            } else {
                                "Local VM".to_string()
                            }
                        })
                    },
                    ts::SMALL,
                    18.,
                    move || {
                        if store.workstation.with(|w| w.is_fail_closed_blocked()) {
                            ink::danger()
                        } else if d.look().klein {
                            d.on_frame()
                        } else {
                            ink::text()
                        }
                    },
                ))
        },
    ))
}
