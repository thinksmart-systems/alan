//! Settings → Companion (`ADR-0073` Phase C3): Primary-Mac Two-Tier `/mnt/term` controls,
//! macOS Screen Recording & Accessibility TCC pre-flight checks, explicit per-app allowlist
//! checkboxes, click-through overlay status, and hard 4-trigger auto-revocation controls.

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, ComponentDescriptor, OffPageDescriptor};
use nsh_ui_sdk::{
    AgentChoice, AgentScope, ButtonPartsConfig, InputPartsConfig, SelectPartsConfig,
    StatusPartsConfig, register_control, use_button_parts, use_input_parts, use_part,
    use_select_parts, use_status_parts, with_agent_scope,
};
use serde_json::{Value, json};

use crate::agent_bridge::{base_state, ids};
use crate::companion::{
    CompanionAppEntry, CompanionTier, IDLE_TIMEOUT_PRESETS_SECS, SecureInputState, TccPaneKind,
    TccPermissionState, format_countdown, format_timeout_preset,
};
use crate::components::*;
use crate::state::Store;

use super::{page_header, page_shell, pill_tag, section_head, setting_row, status_pill};

/// Off-page descriptors published when Settings dialog is closed.
pub(super) fn off_page_descriptors() -> Vec<OffPageDescriptor> {
    vec![
        OffPageDescriptor::new("status")
            .id(ids::SETTINGS_COMPANION_STATUS)
            .label("Companion Status"),
        OffPageDescriptor::new("select")
            .id(ids::SETTINGS_COMPANION_TIER)
            .label("Companion Tier")
            .confirm("Activate or change Primary-Mac Companion /mnt/term projection?")
            .items(CompanionTier::agent_items())
            .actions(["setValue"]),
        OffPageDescriptor::new("button")
            .id(ids::SETTINGS_COMPANION_TAKEOVER)
            .label("Companion Takeover Halt")
            .actions(["press"]),
        OffPageDescriptor::new("input")
            .id(ids::SETTINGS_COMPANION_CUSTOM_APP)
            .label("Companion Custom App ID")
            .actions(["setValue", "clear"]),
        OffPageDescriptor::new("button")
            .id(ids::SETTINGS_COMPANION_ALLOWLIST)
            .label("Companion Tier 2 Per-App Allowlist")
            .confirm("Modify Primary-Mac Companion Tier 2 app allowlist?")
            .actions(["allow", "disallow", "add", "set_timeout"]),
    ]
}

/// Register revealed `nsh-agent/0.3` semantic controls inside Settings → Companion.
pub(super) fn register_controls(store: Store) {
    let _ = use_status_parts(
        StatusPartsConfig::new(
            ids::SETTINGS_COMPANION_STATUS,
            "Companion Status",
            move || {
                untracked(|| {
                    let mut map = base_state(ids::SETTINGS_COMPANION_STATUS);
                    store.companion.with(|c| {
                        map.insert("tier".into(), json!(c.tier.to_wire()));
                        map.insert("active".into(), json!(c.tier.is_active()));
                        map.insert("activating".into(), json!(c.activating));
                        map.insert(
                            "transport".into(),
                            c.active_transport
                                .as_ref()
                                .map_or(Value::Null, |t| json!(t.kind_wire())),
                        );
                        map.insert("idle_timeout_secs".into(), json!(c.idle_timeout_secs));
                        map.insert(
                            "active_idle_timeout_secs".into(),
                            c.active_idle_timeout_secs
                                .map_or(Value::Null, |secs| json!(secs)),
                        );
                        map.insert("remaining_idle_secs".into(), json!(c.remaining_idle_secs));
                        map.insert(
                            "tcc_screen_recording".into(),
                            json!(c.tcc.screen_recording.wire()),
                        );
                        map.insert(
                            "tcc_accessibility".into(),
                            json!(c.tcc.accessibility.wire()),
                        );
                        map.insert(
                            "overlay_visible".into(),
                            json!(c.overlay.effective_visible(c.tier)),
                        );
                        map.insert(
                            "overlay_click_through".into(),
                            json!(c.overlay.click_through),
                        );
                        map.insert(
                            "overlay_suspended_secure_input".into(),
                            json!(c.overlay.suspended_for_secure_input),
                        );
                        map.insert("secure_input_state".into(), json!(c.secure_input_state));
                        map.insert(
                            "allow_unverified_wayland_session".into(),
                            json!(c.allow_unverified_wayland_session),
                        );
                        map.insert("allowlisted_apps".into(), json!(c.allowlisted_app_ids()));
                        map.insert(
                            "last_revocation_reason".into(),
                            c.last_revocation
                                .as_ref()
                                .map_or(Value::Null, |r| json!(r.reason.wire())),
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
            ids::SETTINGS_COMPANION_TIER,
            "Companion Tier",
            CompanionTier::agent_items(),
            move || {
                Some(
                    untracked(|| store.companion.try_get())
                        .map(|c| c.tier.to_wire().to_string())
                        .unwrap_or_else(|| "off".to_string()),
                )
            },
            move |raw| {
                let Some(tier) = CompanionTier::from_wire(raw) else {
                    return Err(format!("unknown companion tier `{raw}`"));
                };
                store.activate_companion(tier);
                Ok(())
            },
        )
        .section("Settings")
        .reveal_by(ids::SETTINGS_OPEN, true)
        .confirm("Activate or change Primary-Mac Companion /mnt/term projection?"),
    );

    let _ = use_button_parts(
        ButtonPartsConfig::new(
            ids::SETTINGS_COMPANION_TAKEOVER,
            "Companion Takeover Halt",
            move || {
                store.trigger_companion_takeover("Takeover button");
                Ok(())
            },
        )
        .section("Settings")
        .reveal_by(ids::SETTINGS_OPEN, true),
    );

    let _ = use_input_parts(
        InputPartsConfig::new(
            ids::SETTINGS_COMPANION_CUSTOM_APP,
            "Companion Custom App ID",
            move || {
                untracked(|| store.companion.try_get())
                    .map(|c| c.custom_app_draft)
                    .unwrap_or_default()
            },
            move |next| {
                store
                    .companion
                    .update(|c| c.custom_app_draft = next.to_string());
                Ok(())
            },
        )
        .section("Settings")
        .reveal_by(ids::SETTINGS_OPEN, true)
        .on_clear(move || {
            store.companion.update(|c| c.custom_app_draft.clear());
            Ok(())
        }),
    );

    let _ = with_agent_scope(
        AgentScope::section("Settings").reveal_by(ids::SETTINGS_OPEN, true),
        || {
            register_control(
                ComponentDescriptor::new("button")
                    .id(ids::SETTINGS_COMPANION_ALLOWLIST)
                    .label("Companion Tier 2 Per-App Allowlist")
                    .confirm("Modify Primary-Mac Companion Tier 2 app allowlist?")
                    .state_fn(move || {
                        let mut map = base_state(ids::SETTINGS_COMPANION_ALLOWLIST);
                        untracked(|| {
                            store.companion.with(|c| {
                                map.insert(
                                    "allowlisted_apps".into(),
                                    json!(c.allowlisted_app_ids()),
                                );
                                map.insert("idle_timeout_secs".into(), json!(c.idle_timeout_secs));
                            });
                        });
                        map
                    })
                    .action_with_context("allow", move |ctx, args| {
                        let Some(app_id) = args.first().and_then(Value::as_str) else {
                            return ActionOutcome::Error("expected app id".into());
                        };
                        match store.toggle_companion_app(app_id, true) {
                            Ok(_) => {
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            }
                            Err(err) => ActionOutcome::Error(err),
                        }
                    })
                    .action_with_context("disallow", move |ctx, args| {
                        let Some(app_id) = args.first().and_then(Value::as_str) else {
                            return ActionOutcome::Error("expected app id".into());
                        };
                        match store.toggle_companion_app(app_id, false) {
                            Ok(_) => {
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            }
                            Err(err) => ActionOutcome::Error(err),
                        }
                    })
                    .action_with_context("add", move |ctx, args| {
                        let Some(app_id) = args.first().and_then(Value::as_str) else {
                            return ActionOutcome::Error("expected app id".into());
                        };
                        match store.add_custom_companion_app(app_id) {
                            Ok(_) => {
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            }
                            Err(err) => ActionOutcome::Error(err),
                        }
                    })
                    .action_with_context("set_timeout", move |ctx, args| {
                        let Some(secs) = args.first().and_then(Value::as_u64) else {
                            return ActionOutcome::Error("expected idle timeout seconds".into());
                        };
                        match store.set_companion_idle_timeout(secs) {
                            Ok(()) => {
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            }
                            Err(err) => ActionOutcome::Error(err),
                        }
                    }),
            )
        },
    );
}

fn tcc_pill(state: TccPermissionState) -> View {
    match state {
        TccPermissionState::Granted => status_pill(state.label(), true),
        TccPermissionState::Denied => warn_pill(state.label()),
        TccPermissionState::Unavailable => status_pill(state.label(), false),
    }
}

fn app_checkbox(allowed: bool, prohibited: bool) -> View {
    view()
        .w(px(16.0))
        .h(px(16.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(if prohibited {
            ink::line()
        } else if allowed {
            ink::accent()
        } else {
            ink::line_strong()
        })
        .bg(if prohibited {
            ink::well()
        } else if allowed {
            ink::accent()
        } else {
            ink::well()
        })
        .flex()
        .items_center()
        .justify_center()
        .child(
            text(if prohibited {
                "×"
            } else if allowed {
                "✓"
            } else {
                ""
            })
            .text_size(px(11.0))
            .text_color(if prohibited { ink::muted } else { ink::card }),
        )
}

fn app_row(store: Store, entry: CompanionAppEntry, idx: usize) -> View {
    let app_id = entry.id.clone();
    let prohibited = entry.is_prohibited();
    let allowed = entry.allowed;
    let subtitle = entry
        .prohibited_reason
        .clone()
        .unwrap_or_else(|| match &entry.bundle_id {
            Some(bundle) if bundle != &entry.display_name => {
                format!("{bundle} · {}", entry.driver_label)
            }
            _ => format!("{} · {}", entry.id, entry.driver_label),
        });

    let toggle_id = app_id;
    let mut r = row()
        .py(px(10.0))
        .gap(px(10.0))
        .items_center()
        .child(app_checkbox(allowed, prohibited))
        .child(
            column()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    row()
                        .gap(px(6.0))
                        .child(
                            body(entry.display_name)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if prohibited { ink::muted } else { ink::text }),
                        )
                        .child(if prohibited {
                            danger_pill("Blocked")
                        } else {
                            pill_tag(entry.driver_label, false)
                        }),
                )
                .child(path(subtitle)),
        );

    if !prohibited {
        r = r
            .cursor_pointer()
            .hover(|s| s.bg(ink::hover()))
            .rounded(px(R_SM))
            .px(px(6.0))
            .on_press(move || {
                let _ = store.toggle_companion_app(&toggle_id, !allowed);
            });
    } else {
        r = r.px(px(6.0));
    }

    column()
        .gap(px(0.0))
        .child(when(move || idx > 0, hairline))
        .child(r)
}

pub fn render(store: Store) -> View {
    let custom_input_parts = use_part::<nsh_ui_sdk::InputParts>(ids::SETTINGS_COMPANION_CUSTOM_APP);
    let takeover_hint = crate::companion::takeover_shortcut_display();
    let takeover_hint_for_card = takeover_hint.clone();

    let status_strip = dynamic(move || {
        let (tier, activating, transport, remaining, overlay, tcc, secure_state, unverified_opt_in) =
            store.companion.with(|c| {
                (
                    c.tier,
                    c.activating,
                    c.active_transport.clone(),
                    c.remaining_idle_secs,
                    c.overlay.clone(),
                    c.tcc,
                    c.secure_input_state,
                    c.allow_unverified_wayland_session,
                )
            });
        let tier_pill = if activating {
            warn_pill("Activating…")
        } else if tier.is_active() {
            status_pill(tier.label(), true)
        } else {
            status_pill(tier.label(), false)
        };
        let mut r = row().flex_wrap().gap(px(6.0)).child(tier_pill);
        if let Some(tr) = transport {
            r = r.child(pill_tag(
                format!("{} · {}", tr.kind_label(), tr.target_label()),
                true,
            ));
        }
        if tier.is_active() {
            r = r.child(pill_tag(
                format!("Idle lease {}", format_countdown(remaining)),
                false,
            ));
            let overlay_badge = if overlay.suspended_for_secure_input {
                warn_pill(overlay.status_label(tier))
            } else if overlay.effective_visible(tier) {
                status_pill(overlay.status_label(tier), true)
            } else {
                pill_tag(overlay.status_label(tier), false)
            };
            r = r.child(overlay_badge);
        } else if !tcc.platform_supported {
            r = r.child(pill_tag("Linux · TCC unavailable", false));
        }
        if secure_state == SecureInputState::Unverifiable {
            if unverified_opt_in {
                r = r.child(warn_pill("Unverified Wayland (session opt-in)"));
            } else if tier.is_active() {
                r = r.child(warn_pill("Secure input unverifiable · Fail-closed"));
            }
        }
        r
    });

    let tier_selector = {
        let mut bar = segmented_bar();
        for (label, target_tier) in [
            ("Off", CompanionTier::Off),
            ("Tier 1 · Read-Only", CompanionTier::Tier1ReadOnly),
            ("Tier 2 · Interactive", CompanionTier::Tier2Interactive),
        ] {
            bar = bar.child(segment(
                label,
                move || store.companion.with(|c| c.tier == target_tier),
                move || store.activate_companion(target_tier),
            ));
        }
        bar
    };

    let activation_group = column()
        .gap(px(0.0))
        .child(section_head(
            "Two-Tier Projection (/mnt/term)",
            Some("Opt-in · Unmounted by default"),
        ))
        .child(setting_row(
            "Companion mode",
            move || {
                store.companion.with(|c| match c.tier {
                    CompanionTier::Off => {
                        if let Some(target) = store.resolve_companion_target() {
                            format!(
                                "Mode B active (/mnt/term unmounted). Target: {} ({}). Raw primary-Mac shell and credentials are never exported.",
                                target.target_label(),
                                target.kind_label()
                            )
                        } else {
                            "Mode B active. Attach a local Alan host or paired remote Workstation first to enable /mnt/term.".to_string()
                        }
                    }
                    CompanionTier::Tier1ReadOnly => {
                        "Tier 1 read-only active: projects /mnt/term/selection (clipboard) and /mnt/term/screen. /mnt/term/ui is disabled.".to_string()
                    }
                    CompanionTier::Tier2Interactive => {
                        format!(
                            "Tier 2 interactive active for {} allowlisted app(s) under /mnt/term/ui/<app> with a click-through presence overlay.",
                            c.allowlisted_app_ids().len()
                        )
                    }
                })
            },
            tier_selector,
        ))
        .child(
            row()
                .pb(px(10.0))
                .gap(px(8.0))
                .items_center()
                .child(view().flex_1().child(status_strip))
                .child(when(
                    move || store.companion.with(|c| c.tier.is_active()),
                    move || {
                        row()
                            .gap(px(6.0))
                            .child(button_sized(
                                "Extend Lease",
                                Tone::Plain,
                                BtnSize::Xs,
                                move || store.record_companion_human_presence(),
                            ))
                            .child(button_sized(
                                format!("Takeover  {takeover_hint}"),
                                Tone::Danger,
                                BtnSize::Xs,
                                move || store.trigger_companion_takeover("Settings Takeover button"),
                            ))
                    },
                )),
        );

    let tcc_group = column()
        .gap(px(0.0))
        .child(section_head(
            "macOS Permissions (TCC Pre-Flight)",
            Some("Read-only check"),
        ))
        .child(setting_row(
            "Screen Recording",
            "Required for on-demand /mnt/term/screen captures and Tier 2 interactive UI.",
            view().child(dynamic(move || {
                let (state, supported) = store
                    .companion
                    .with(|c| (c.tcc.screen_recording, c.tcc.platform_supported));
                let mut r = row().gap(px(8.0)).child(tcc_pill(state));
                if supported && !state.is_granted() {
                    r = r.child(button_sized(
                        "Open Settings",
                        Tone::Plain,
                        BtnSize::Xs,
                        move || {
                            store.open_companion_tcc_settings(TccPaneKind::ScreenRecording);
                        },
                    ));
                }
                r
            })),
        ))
        .child(hairline())
        .child(setting_row(
            "Accessibility",
            "Required for Tier 2 /mnt/term/ui/<app> observation and actuation (non-nsh apps).",
            view().child(dynamic(move || {
                let (state, supported) = store
                    .companion
                    .with(|c| (c.tcc.accessibility, c.tcc.platform_supported));
                let mut r = row().gap(px(8.0)).child(tcc_pill(state));
                if supported && !state.is_granted() {
                    r = r.child(button_sized(
                        "Open Settings",
                        Tone::Plain,
                        BtnSize::Xs,
                        move || {
                            store.open_companion_tcc_settings(TccPaneKind::Accessibility);
                        },
                    ));
                }
                r
            })),
        ));

    let allowlist_group = column()
        .gap(px(8.0))
        .child(section_head(
            "Tier 2 Per-App Allowlist",
            Some("Zero raw shell or credential exposure"),
        ))
        .child(small(
            "Check the exact desktop apps Personal Root may inspect or operate under /mnt/term/ui/<app>. Terminals, shells, Keychain Access, password managers, and System Settings are structurally blocked.",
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
                        .rounded(px(R_MD))
                        .border_1()
                        .border_color(ink::line_strong)
                        .bg(ink::well)
                        .child({
                            let inp = input()
                                .placeholder("Add app or bundle ID (e.g. com.apple.TextEdit, cadio)")
                                .value(move || store.companion.with(|c| c.custom_app_draft.clone()))
                                .on_submit(move |v: &str| {
                                    let _ = store.add_custom_companion_app(v);
                                });
                            if let Some(p) = &custom_input_parts {
                                p.bind_text_input(inp)
                            } else {
                                inp.on_change(move |v: &str| {
                                    store
                                        .companion
                                        .update(|c| c.custom_app_draft = v.to_string());
                                })
                            }
                        }),
                )
                .child(button_sized("Add App", Tone::Primary, BtnSize::Sm, move || {
                    let draft = store
                        .companion
                        .with_untracked(|c| c.custom_app_draft.clone());
                    let _ = store.add_custom_companion_app(&draft);
                })),
        )
        .child(when(
            move || store.companion.with(|c| c.apps.is_empty()),
            || {
                view().py(px(10.0)).child(small(
                    "No desktop apps discovered yet. Click Refresh or add an app/bundle identifier above.",
                ))
            },
        ))
        .child(each(
            move || store.companion.with(|c| c.apps.clone()),
            |app: &CompanionAppEntry| format!("{}:{}", app.id, app.allowed),
            move |app, idx| app_row(store, app.get(), idx.get()),
        ));

    let timeout_selector = {
        let mut bar = segmented_bar();
        for secs in IDLE_TIMEOUT_PRESETS_SECS {
            let label = format_timeout_preset(secs);
            bar = bar.child(segment(
                label,
                move || store.companion.with(|c| c.idle_timeout_secs == secs),
                move || {
                    let _ = store.set_companion_idle_timeout(secs);
                },
            ));
        }
        bar
    };

    let revocation_group = column()
        .gap(px(0.0))
        .child(section_head(
            "Hard Auto-Revocation & Presence Overlay",
            Some("4 immediate teardown triggers"),
        ))
        .child(setting_row(
            "Idle timeout",
            move || {
                store.companion.with(|c| {
                    if let Some(active_secs) = c.active_idle_timeout_secs
                        && c.tier.is_active()
                        && active_secs != c.idle_timeout_secs
                    {
                        format!(
                            "Active lease stays {} until re-activated; saved preference ({}) applies on next activation. Extended only by authentic human presence.",
                            format_timeout_preset(active_secs),
                            format_timeout_preset(c.idle_timeout_secs),
                        )
                    } else {
                        "Automatically unmounts /mnt/term after inactivity. Extended only by authentic human presence (hardware HID or direct Alan UI input), never by agent traffic.".to_string()
                    }
                })
            },
            timeout_selector,
        ))
        .child(hairline())
        .child(setting_row(
            "Click-through overlay & triggers",
            format!(
                "Tier 2 displays a click-through border (ignoresMouseEvents = true) that suspends automatically during Secure Input. Revokes immediately on toggle-off, screen lock/sleep, idle expiry, or Takeover ({takeover_hint_for_card})."
            ),
            view().child(dynamic(move || {
                let (lock_armed, hotkey_ok) = store
                    .companion
                    .with(|c| (c.screen_lock_guard_armed, c.takeover_shortcut_registered));
                row()
                    .gap(px(6.0))
                    .child(status_pill(
                        if lock_armed {
                            "Lock/Sleep armed"
                        } else {
                            "Lock guard unavailable"
                        },
                        lock_armed,
                    ))
                    .child(status_pill(
                        if hotkey_ok {
                            "Global Takeover armed"
                        } else {
                            "In-app Takeover armed"
                        },
                        hotkey_ok,
                    ))
            })),
        ))
        .child(when(
            move || {
                store
                    .companion
                    .with(|c| c.secure_input_state == SecureInputState::Unverifiable || !c.tcc.is_macos())
            },
            move || {
                let opt_in_bar = segmented_bar()
                    .child(segment(
                        "Fail-closed",
                        move || {
                            store
                                .companion
                                .with(|c| !c.allow_unverified_wayland_session)
                        },
                        move || store.set_allow_unverified_wayland_session(false),
                    ))
                    .child(segment(
                        "Allow (session)",
                        move || {
                            store
                                .companion
                                .with(|c| c.allow_unverified_wayland_session)
                        },
                        move || store.set_allow_unverified_wayland_session(true),
                    ));
                column().gap(px(0.0)).child(hairline()).child(setting_row(
                    "Unverified Wayland capture",
                    "This compositor cannot attest password fields in other apps. Sensitive capture stays blocked unless enabled for this session only (resets on lock, sleep, idle, Takeover, or restart; password-manager MIME filtering stays active).",
                    opt_in_bar,
                ))
            },
        ))
        .child(dynamic(move || {
            match store.companion.with(|c| c.last_revocation.clone()) {
                Some(rec) => {
                    let detail = rec
                        .detail
                        .as_deref()
                        .map(|d| format!(" ({d})"))
                        .unwrap_or_default();
                    view().pt(px(8.0)).child(
                        card().p(px(10.0)).child(
                            small(format!(
                                "Last revocation: {}{detail} · {}",
                                rec.reason.label(),
                                rec.at_rfc3339
                            ))
                            .text_color(ink::muted),
                        ),
                    )
                }
                None => view(),
            }
        }));

    let error_banner = dynamic(
        move || match store.companion.with(|c| c.last_error.clone()) {
            Some(err) => card()
                .p(px(12.0))
                .border_color(ink::danger)
                .bg(ink::danger_wash)
                .child(small(err).text_color(ink::danger)),
            None => view(),
        },
    );

    page_shell(
        column()
            .child(page_header(
                "Companion",
                "Plan 9 /mnt/term primary-Mac foreground projection for your active Workstation Host.",
                button_sized("Refresh", Tone::Plain, BtnSize::Xs, move || {
                    store.refresh_companion_environment();
                }),
            ))
            .child(error_banner)
            .child(activation_group)
            .child(tcc_group)
            .child(allowlist_group)
            .child(revocation_group),
    )
}

/// Top-bar Companion status pill showing active tier, tabular idle lease countdown,
/// and one-click emergency Takeover `Stop` button.
pub(crate) fn render_top_bar_pill(store: Store) -> View {
    view().child(when(
        move || store.companion.with(|c| c.tier.is_active()),
        move || {
            let d = store.desktop;
            let takeover_hint = crate::companion::takeover_shortcut_display();
            row()
                .h(px(28.))
                .gap(px(4.))
                .px(px(7.))
                .rounded(px(7.))
                .bg(move || {
                    if d.look().klein {
                        d.frame_hover()
                    } else {
                        ink::accent_wash()
                    }
                })
                .child(
                    row()
                        .gap(px(5.))
                        .cursor_pointer()
                        .tooltip(crate::desktop::hint("Open Primary-Mac Companion settings"))
                        .on_press(move || {
                            store.open_settings_tab(crate::state::SettingsTab::Companion);
                        })
                        .child(status_dot(6., move || {
                            if store
                                .companion
                                .with(|c| c.overlay.suspended_for_secure_input)
                            {
                                ink::wait()
                            } else {
                                ink::run()
                            }
                        }))
                        .child(
                            styled(
                                move || {
                                    store.companion.with(|c| {
                                        format!(
                                            "{} · {}",
                                            c.tier.short_label(),
                                            format_countdown(c.remaining_idle_secs)
                                        )
                                    })
                                },
                                ts::SMALL,
                                18.,
                                move || {
                                    if d.look().klein {
                                        d.on_frame()
                                    } else {
                                        ink::accent()
                                    }
                                },
                            )
                            .tabular_nums(),
                        ),
                )
                .child(
                    view()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(ink::danger_wash)
                        .cursor_pointer()
                        .accessible(true)
                        .role(AccessibilityRole::Button)
                        .label("Takeover halt Companion")
                        .tooltip(crate::desktop::hint(format!(
                            "Takeover — halt /mnt/term ({takeover_hint})"
                        )))
                        .on_press(move || {
                            store.trigger_companion_takeover("Top-bar Takeover button");
                        })
                        .child(
                            text("Stop")
                                .text_size(px(ts::CAPTION))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ink::danger),
                        ),
                )
        },
    ))
}
