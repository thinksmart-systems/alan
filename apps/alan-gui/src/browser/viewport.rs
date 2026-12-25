//! Live `/mnt/browser` Human Takeover Viewport overlay, top-bar primary-bridge & takeover
//! indicators, and `nsh-agent/0.3` semantic controls (`ADR-0073` Phase B, Tasks 2.2 & 3.1).

use nsh_core::element::{ImageSrc, input};
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, ComponentDescriptor};
use nsh_ui_sdk::{
    DialogParts, DialogPartsConfig, StatusPartsConfig, register_control, use_dialog_parts,
    use_layer_stack, use_part, use_status_parts,
};
use serde_json::{Value, json};

use crate::agent_bridge::{base_state, ids};
use crate::components::*;
use crate::state::Store;
use crate::tactile;

use super::{BrowserActionKind, BrowserStatusDto, HighImpactYieldDto};

fn warn_pill(label: impl IntoReactive<SharedString>) -> View {
    tag_toned(label, ink::wait, ink::warn_wash)
}

fn danger_pill(label: impl IntoReactive<SharedString>) -> View {
    tag_toned(label, ink::danger, ink::danger_wash)
}

fn ok_pill(label: impl IntoReactive<SharedString>) -> View {
    tag_toned(label, ink::run, ink::run_wash)
}

fn accent_pill(label: impl IntoReactive<SharedString>) -> View {
    tag_toned(label, ink::accent, ink::accent_wash)
}

/// Register `nsh-agent/0.3` controls for `/mnt/browser` status and viewport lifecycle.
///
/// SECURITY: Sensitive human takeover input (`sensitive_input_draft`) is NEVER exposed in any
/// `state_fn` or `nsh-agent/0.3` descriptor.
pub(crate) fn register_controls(store: Store) {
    let _ = use_status_parts(
        StatusPartsConfig::new(ids::BROWSER_STATUS, "Browser Status", move || {
            untracked(|| {
                let mut map = base_state(ids::BROWSER_STATUS);
                let open = store.browser.with(|b| b.open);
                map.insert("viewport_open".into(), json!(open));
                if let Some((key, st)) = store.active_browser_status_untracked() {
                    map.insert("mounted".into(), json!(true));
                    map.insert("instance_key".into(), json!(key));
                    map.insert("backend".into(), json!(st.backend.as_str()));
                    map.insert("profile_isolated".into(), json!(st.profile_isolated));
                    map.insert("active_tab_count".into(), json!(st.active_tab_count));
                    map.insert("takeover_active".into(), json!(st.takeover.active));
                    map.insert(
                        "takeover_tab_id".into(),
                        st.takeover
                            .pending_yield
                            .as_ref()
                            .map_or(Value::Null, |y| json!(y.tab_id)),
                    );
                    map.insert(
                        "takeover_reason".into(),
                        st.takeover
                            .pending_yield
                            .as_ref()
                            .map_or(Value::Null, |y| json!(y.reason.as_str())),
                    );
                    map.insert(
                        "primary_bridge_active".into(),
                        json!(st.primary_bridge_indicator_visible()),
                    );
                    map.insert(
                        "primary_bridge_banner".into(),
                        st.primary_bridge
                            .indicator
                            .banner_text
                            .as_ref()
                            .map_or(Value::Null, |t| json!(t)),
                    );
                    map.insert(
                        "primary_bridge_domains".into(),
                        json!(st.primary_bridge.allowed_domains),
                    );
                    map.insert(
                        "pending_confirmation_count".into(),
                        json!(st.pending_confirmations.len()),
                    );
                } else {
                    map.insert("mounted".into(), json!(false));
                    map.insert("takeover_active".into(), json!(false));
                    map.insert("primary_bridge_active".into(), json!(false));
                    map.insert("pending_confirmation_count".into(), json!(0));
                }
                map
            })
        })
        .section("Browser"),
    );

    let open_sig = signal(false);
    effect(move || {
        let is_open = store.browser.with(|b| b.open);
        if open_sig.get_untracked() != is_open {
            open_sig.set(is_open);
        }
    });
    let _ = use_dialog_parts(
        DialogPartsConfig::new(
            ids::BROWSER_VIEWPORT_OPEN,
            "Browser Takeover Viewport",
            open_sig,
            move |want_open| {
                if want_open {
                    store.open_browser_viewport(None, None, None);
                } else {
                    store.close_browser_viewport();
                }
            },
        )
        .close_on_backdrop(false)
        .section("Browser"),
    );

    if let Some(layers) = use_layer_stack() {
        layers.register_layer("alan.browser.viewport_open", open_sig, move |_reason| {
            store.close_browser_viewport();
        });
    }

    let _ = register_control(
        ComponentDescriptor::new("button")
            .id(ids::BROWSER_ACTIONS)
            .label("Browser Takeover Controls")
            .confirm("Control browser takeover viewport or backend?")
            .state_fn(move || {
                let mut map = base_state(ids::BROWSER_ACTIONS);
                untracked(|| {
                    map.insert(
                        "viewport_open".into(),
                        json!(store.browser.with(|b| b.open)),
                    );
                    map.insert(
                        "takeover_active".into(),
                        json!(
                            store
                                .active_browser_status_untracked()
                                .is_some_and(|(_, s)| s.takeover.active)
                        ),
                    );
                });
                map
            })
            .action_with_context("open_viewport", move |ctx, args| {
                let tab = args
                    .first()
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                store.open_browser_viewport(None, tab, None);
                ctx.emit_commit();
                ActionOutcome::Ok
            })
            .action_with_context("close_viewport", move |ctx, _| {
                store.close_browser_viewport();
                ctx.emit_commit();
                ActionOutcome::Ok
            })
            .action_with_context("refresh_frame", move |ctx, _| {
                store.refresh_browser_frame();
                ctx.emit_commit();
                ActionOutcome::Ok
            })
            .action_with_context("resume_takeover", move |ctx, _| {
                store.resume_agent_after_takeover();
                ctx.emit_commit();
                ActionOutcome::Ok
            })
            .action_with_context("cancel_takeover", move |ctx, _| {
                store.cancel_browser_takeover();
                ctx.emit_commit();
                ActionOutcome::Ok
            })
            .action_with_context("switch_isolated", move |ctx, _| {
                store.switch_browser_to_isolated();
                ctx.emit_commit();
                ActionOutcome::Ok
            }),
    );
}

/// Persistent top-bar pills for `/mnt/browser`:
/// 1. Primary Browser Bridge persistent active indicator (whenever opt-in primary bridge is active).
/// 2. Live Browser Takeover alert pill (whenever a tab is paused awaiting human completion).
pub(crate) fn render_top_bar_pills(store: Store) -> View {
    let d = store.desktop;
    row()
        .gap(px(6.))
        .child(when(
            move || {
                store
                    .active_browser_status()
                    .is_some_and(|(_, st)| st.primary_bridge_indicator_visible())
            },
            move || {
                row()
                    .h(px(28.))
                    .gap(px(5.))
                    .px(px(8.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .bg(move || {
                        if d.look().klein {
                            d.frame_hover()
                        } else {
                            ink::warn_wash()
                        }
                    })
                    .accessible(true)
                    .role(AccessibilityRole::Button)
                    .label("Primary Browser Bridge Active")
                    .tooltip(crate::desktop::hint(move || {
                        store
                            .active_browser_status()
                            .and_then(|(_, st)| st.primary_bridge.indicator.banner_text)
                            .unwrap_or_else(|| {
                                "Alan Primary Browser Bridge is active on approved domains/tabs."
                                    .to_string()
                            })
                    }))
                    .on_press(move || store.open_browser_viewport(None, None, None))
                    .child(status_dot(6., ink::wait))
                    .child(styled(
                        "Primary Browser Bridge",
                        ts::SMALL,
                        18.,
                        move || {
                            if d.look().klein {
                                hex(0xffdb91)
                            } else {
                                ink::wait()
                            }
                        },
                    ))
            },
        ))
        .child(when(
            move || {
                store
                    .active_browser_status()
                    .is_some_and(|(_, st)| st.takeover.active)
            },
            move || {
                row()
                    .h(px(28.))
                    .gap(px(5.))
                    .px(px(8.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .bg(ink::danger_wash)
                    .accessible(true)
                    .role(AccessibilityRole::Button)
                    .label("Browser Takeover Needed")
                    .tooltip(crate::desktop::hint(
                        "Open live /mnt/browser human takeover viewport",
                    ))
                    .on_press(move || store.open_browser_viewport(None, None, None))
                    .child(status_dot(6., ink::danger))
                    .child(styled(
                        move || {
                            store
                                .active_browser_status()
                                .and_then(|(_, st)| {
                                    st.takeover
                                        .pending_yield
                                        .map(|y| format!("Takeover · {}", y.reason.label()))
                                })
                                .unwrap_or_else(|| "Browser Takeover".to_string())
                        },
                        ts::SMALL,
                        18.,
                        ink::danger,
                    ))
            },
        ))
}

fn high_impact_card(store: Store, instance_key: String, req: HighImpactYieldDto) -> View {
    let tab_id = req.tab_id.clone();
    let matched_att = store.find_matching_high_impact_attention(
        &instance_key,
        Some(&tab_id),
        Some(&req.yield_id),
    );

    let actions = match matched_att {
        Some(att) => {
            let approve_att = att.clone();
            let reject_att = att;
            row()
                .gap(px(8.0))
                .child(button_sized(
                    "Reject",
                    Tone::Danger,
                    BtnSize::Xs,
                    move || {
                        store.respond(&reject_att, "reject");
                    },
                ))
                .child(button_sized(
                    "Allow Once",
                    Tone::Primary,
                    BtnSize::Xs,
                    move || {
                        store.respond(&approve_att, "approve");
                    },
                ))
        }
        None => row().child(caption(
            "Awaiting Host single-action confirmation (context remains tainted after approval).",
        )),
    };

    card()
        .p(px(12.0))
        .gap(px(6.0))
        .border_color(ink::wait)
        .bg(ink::warn_wash)
        .child(
            row()
                .gap(px(6.0))
                .child(warn_pill(req.impact.label()))
                .child(body(req.summary).font_weight(FontWeight::MEDIUM)),
        )
        .child(path(format!(
            "tab={} · action={} · {}",
            req.tab_id,
            req.action.as_str(),
            req.url
        )))
        .child(small(
            "Taint gate: approving executes this single action only and never clears context taint.",
        ))
        .child(actions)
}

fn render_viewport_body(store: Store, key: String, status: Option<BrowserStatusDto>) -> View {
    let takeover = status
        .as_ref()
        .and_then(|s| s.takeover.pending_yield.clone());
    let selected_tab_id = store
        .browser
        .with(|b| b.selected_tab_id.clone())
        .or_else(|| {
            status
                .as_ref()
                .and_then(|s| s.preferred_tab_id().map(ToString::to_string))
        });
    let active_tab = status.as_ref().and_then(|s| {
        selected_tab_id
            .as_deref()
            .and_then(|id| s.tabs.iter().find(|t| t.id == id))
            .or_else(|| s.tabs.first())
    });

    let headline = takeover
        .as_ref()
        .map(|y| {
            if y.title.trim().is_empty() {
                format!("Human Takeover · {}", y.reason.label())
            } else {
                y.title.clone()
            }
        })
        .or_else(|| {
            active_tab.map(|t| {
                if t.title.trim().is_empty() {
                    format!("Tab {}", t.id)
                } else {
                    t.title.clone()
                }
            })
        })
        .unwrap_or_else(|| "Workstation Browser Viewport".to_string());

    let target_url = takeover
        .as_ref()
        .map(|y| y.url.clone())
        .or_else(|| active_tab.map(|t| t.url.clone()))
        .unwrap_or_else(|| "No active tab".to_string());

    let mut header_badges = row().flex_wrap().gap(px(6.0));
    if let Some(y) = &takeover {
        header_badges = header_badges.child(danger_pill(format!("Takeover: {}", y.reason.label())));
    }
    if let Some(st) = &status {
        header_badges = header_badges.child(if st.primary_bridge_indicator_visible() {
            warn_pill(st.backend.label())
        } else {
            ok_pill(st.backend.label())
        });
        if st.context_tainted_reads > 0 {
            header_badges = header_badges.child(accent_pill("Context Tainted"));
        }
    }

    let bridge_banner = match status
        .as_ref()
        .filter(|s| s.primary_bridge_indicator_visible())
    {
        Some(st) => {
            let banner_text = st
                .primary_bridge
                .indicator
                .banner_text
                .clone()
                .unwrap_or_else(|| "Primary Browser Bridge is active on approved scope.".into());
            card()
                .p(px(10.0))
                .border_color(ink::wait)
                .bg(ink::warn_wash)
                .child(
                    row()
                        .gap(px(10.0))
                        .items_center()
                        .child(
                            column()
                                .flex_1()
                                .min_w(px(0.0))
                                .gap(px(2.0))
                                .child(
                                    small("Primary Browser Bridge Active")
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(ink::wait),
                                )
                                .child(caption(banner_text)),
                        )
                        .child(button_sized(
                            "Switch to Isolated",
                            Tone::Plain,
                            BtnSize::Xs,
                            move || store.switch_browser_to_isolated(),
                        )),
                )
        }
        None => view(),
    };

    let frame_surface = dynamic(move || {
        // Track only frame_revision so typing in Ref/Key inputs or transient notices never
        // re-clones or re-decodes multi-MB PNG screenshots.
        let _rev = store.browser.with(|b| b.frame_revision);
        let frame = store.browser.with_untracked(|b| b.frame.clone());
        let handoff = store.browser_window_handoff_target();
        let can_focus_local = handoff.can_focus_local_window();
        let hint_title = store
            .active_browser_status()
            .and_then(|(_, st)| {
                st.takeover
                    .pending_yield
                    .map(|y| y.viewport_hint.window_title)
            })
            .unwrap_or_else(|| "Isolated Workstation Chromium".to_string());
        let handoff_note = handoff.guidance(&hint_title);

        let inner = match frame {
            Some(f) if f.blocked_by_takeover => {
                let mut actions = row().gap(px(8.0));
                if can_focus_local {
                    actions = actions.child(button_sized(
                        "Focus Browser Window",
                        Tone::Primary,
                        BtnSize::Sm,
                        move || store.focus_browser_takeover_window(),
                    ));
                }
                actions = actions.child(button_sized(
                    "Retry Frame",
                    Tone::Plain,
                    BtnSize::Sm,
                    move || store.refresh_browser_frame(),
                ));
                column()
                    .p(px(20.0))
                    .gap(px(10.0))
                    .items_center()
                    .child(ok_pill("Credential-Isolated Takeover Shield Active"))
                    .child(
                        body("Screenshot streaming is paused by /mnt/browser during sensitive takeover.")
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .child(small(if can_focus_local {
                        format!(
                            "Complete login, MFA, CAPTCHA, or payment directly inside `{hint_title}`. Passwords and payment fields are never read into AgentFS, Tape, or rollout logs."
                        )
                    } else {
                        handoff_note
                    }))
                    .child(actions)
            }
            Some(f) if f.data_uri.is_some() => {
                let uri = f
                    .data_uri
                    .as_deref()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                column()
                    .gap(px(6.0))
                    .child(
                        view()
                            .w_full()
                            .h(px(300.0))
                            .rounded(px(R_SM))
                            .overflow_hidden()
                            .bg(ink::well)
                            .child(image(ImageSrc::from(uri)).w_full().h_full()),
                    )
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(caption(format!(
                                "Live frame from /mnt/browser/tabs/{}/screenshot.png · {} bytes · {}",
                                f.tab_id, f.png_bytes_len, f.captured_at
                            )))
                            .child(view().flex_1())
                            .child(when(
                                move || store.browser.with(|b| b.loading_frame),
                                || caption("Refreshing…"),
                            )),
                    )
            }
            Some(f) if f.error.is_some() => {
                let mut col = column()
                    .p(px(16.0))
                    .gap(px(8.0))
                    .child(small(f.error.unwrap_or_default()).text_color(ink::danger));
                if can_focus_local {
                    col = col.child(button_sized(
                        "Focus Browser Window",
                        Tone::Plain,
                        BtnSize::Xs,
                        move || store.focus_browser_takeover_window(),
                    ));
                } else {
                    col = col.child(caption(handoff_note));
                }
                col
            }
            _ => column()
                .p(px(24.0))
                .items_center()
                .gap(px(8.0))
                .child(small(move || {
                    if store.browser.with(|b| b.loading_frame) {
                        "Loading live frame from /mnt/browser…"
                    } else if can_focus_local {
                        "No frame captured yet. Click Refresh Frame or Focus Browser Window."
                    } else {
                        "No frame captured yet. Click Refresh Frame."
                    }
                })),
        };

        card().p(px(10.0)).bg(ink::well).child(inner)
    });

    let takeover_active = status.as_ref().is_some_and(|s| s.takeover.active);
    let controls_bar = dynamic(move || {
        let shielded = takeover_active
            || store
                .browser
                .with(|b| b.frame.as_ref().is_some_and(|f| f.blocked_by_takeover));
        let handoff = store.browser_window_handoff_target();
        let can_focus_local = handoff.can_focus_local_window();
        if shielded {
            // During active takeover, real `browserfs` blocks `/mnt/browser/tabs/<id>/act` with
            // `NoAccess` and enforces `direct_human_viewport_only`. Hide `/act` controls and direct
            // human input strictly to the isolated browser window.
            let mut bar = row().flex_wrap().gap(px(8.0)).items_center();
            if can_focus_local {
                bar = bar.child(button_sized(
                    "Focus Browser Window",
                    Tone::Primary,
                    BtnSize::Xs,
                    move || store.focus_browser_takeover_window(),
                ));
            }
            return bar
                .child(button_sized("Refresh Frame", Tone::Plain, BtnSize::Xs, move || {
                    store.refresh_browser_frame();
                }))
                .child(caption(
                    "Direct human window entry only — credentials never cross /mnt/browser/act or Agent Tape.",
                ));
        }

        let mut nav_row = row()
            .flex_wrap()
            .gap(px(6.0))
            .child(button_sized(
                "Refresh Frame",
                Tone::Plain,
                BtnSize::Xs,
                move || {
                    store.refresh_browser_frame();
                },
            ))
            .child(button_sized(
                "Scroll Up",
                Tone::Plain,
                BtnSize::Xs,
                move || {
                    store.browser_takeover_scroll(-320);
                },
            ))
            .child(button_sized(
                "Scroll Down",
                Tone::Plain,
                BtnSize::Xs,
                move || store.browser_takeover_scroll(320),
            ))
            .child(button_sized("Back", Tone::Plain, BtnSize::Xs, move || {
                store.browser_takeover_nav(BrowserActionKind::Back);
            }))
            .child(button_sized(
                "Forward",
                Tone::Plain,
                BtnSize::Xs,
                move || {
                    store.browser_takeover_nav(BrowserActionKind::Forward);
                },
            ))
            .child(button_sized(
                "Reload",
                Tone::Plain,
                BtnSize::Xs,
                move || {
                    store.browser_takeover_nav(BrowserActionKind::Reload);
                },
            ))
            .child(view().flex_1());
        if can_focus_local {
            nav_row = nav_row.child(button_sized(
                "Focus Browser Window",
                Tone::Plain,
                BtnSize::Xs,
                move || store.focus_browser_takeover_window(),
            ));
        }

        column().gap(px(8.0)).child(nav_row).child(
            row()
                .gap(px(8.0))
                .child(
                    view()
                        .w(px(110.0))
                        .h(px(28.0))
                        .px(px(8.0))
                        .justify_center()
                        .rounded(px(R_SM))
                        .border_1()
                        .border_color(ink::line_strong)
                        .bg(ink::well)
                        .child(
                            input()
                                .placeholder("Ref (e.g. e1)")
                                .value(move || {
                                    store.browser_drafts.with(|d| d.action_ref_draft.clone())
                                })
                                .on_change(move |v: &str| {
                                    store
                                        .browser_drafts
                                        .update(|d| d.action_ref_draft = v.to_string());
                                }),
                        ),
                )
                .child(button_sized(
                    "Click Ref",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
                        let r = store
                            .browser_drafts
                            .with_untracked(|d| d.action_ref_draft.clone());
                        store.browser_takeover_click(r);
                    },
                ))
                .child(
                    view()
                        .w(px(110.0))
                        .h(px(28.0))
                        .px(px(8.0))
                        .justify_center()
                        .rounded(px(R_SM))
                        .border_1()
                        .border_color(ink::line_strong)
                        .bg(ink::well)
                        .child(
                            input()
                                .placeholder("Key (Enter)")
                                .value(move || {
                                    store.browser_drafts.with(|d| d.action_key_draft.clone())
                                })
                                .on_change(move |v: &str| {
                                    store
                                        .browser_drafts
                                        .update(|d| d.action_key_draft = v.to_string());
                                })
                                .on_submit(move |v: &str| {
                                    store.browser_takeover_press_key(v.to_string());
                                }),
                        ),
                )
                .child(button_sized(
                    "Press Key",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
                        let k = store
                            .browser_drafts
                            .with_untracked(|d| d.action_key_draft.clone());
                        store.browser_takeover_press_key(k);
                    },
                )),
        )
    });

    let confirmations = status
        .as_ref()
        .map(|s| s.pending_confirmations.clone())
        .unwrap_or_default();
    let mut confirm_section = column().gap(px(8.0));
    for req in confirmations {
        confirm_section = confirm_section.child(high_impact_card(store, key.clone(), req));
    }

    let feedback_banner = dynamic(move || {
        let (err, notice) = store
            .browser
            .with(|b| (b.last_error.clone(), b.last_notice.clone()));
        if let Some(err) = err {
            card()
                .p(px(10.0))
                .border_color(ink::danger)
                .bg(ink::danger_wash)
                .child(small(err).text_color(ink::danger))
        } else if let Some(msg) = notice {
            card().p(px(8.0)).child(caption(msg))
        } else {
            view()
        }
    });

    column()
        .gap(px(12.0))
        .child(
            row()
                .items_start()
                .gap(px(10.0))
                .child(
                    column()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(4.0))
                        .child(header_badges)
                        .child(title(headline))
                        .child(path(target_url)),
                )
                .child(button("Close", Tone::Quiet, move || {
                    store.close_browser_viewport();
                })),
        )
        .child(bridge_banner)
        .child(feedback_banner)
        .child(frame_surface)
        .child(controls_bar)
        .child(confirm_section)
        .child(divider_h())
        .child(
            row()
                .gap(px(8.0))
                .items_center()
                .child(caption(
                    "Zero credential persistence: takeover inputs never enter Agent Tape, rollout logs, or prefs.",
                ))
                .child(view().flex_1())
                .child(button_sized(
                    "Cancel Takeover",
                    Tone::Danger,
                    BtnSize::Sm,
                    move || store.cancel_browser_takeover(),
                ))
                .child(button_sized(
                    "Resume Agent",
                    Tone::Primary,
                    BtnSize::Sm,
                    move || store.resume_agent_after_takeover(),
                )),
        )
}

/// Modal overlay rendered by `workbench_root` when the live Browser Takeover Viewport is open.
pub fn render_overlay(store: Store) -> View {
    let dialog = use_part::<DialogParts>(ids::BROWSER_VIEWPORT_OPEN);
    let mut sheet = card()
        .w(px(740.0))
        .max_h(px(760.0))
        .rounded(px(R_MD))
        .p(px(18.0))
        .border_color(ink::line_strong)
        .shadow(floating())
        .child(scroll().flex_1().min_h(px(0.0)).child(dynamic(move || {
            let (key, status) = store
                .active_browser_status()
                .map(|(k, s)| (k, Some(s)))
                .unwrap_or_else(|| {
                    (
                        store
                            .browser
                            .with(|b| b.instance_key.clone().unwrap_or_default()),
                        None,
                    )
                });
            render_viewport_body(store, key, status)
        })));
    if let Some(d) = &dialog {
        (sheet, _) = d.bind_content(sheet);
    }

    let backdrop = view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .bg(ink::backdrop);
    let backdrop = if let Some(d) = &dialog {
        d.bind_backdrop(backdrop)
    } else {
        backdrop
    };
    view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(48.0))
        .child(backdrop)
        .child(tactile::reveal(
            sheet,
            0.0,
            -6.0,
            Some(0.98),
            tactile::PALETTE_MS,
            false,
        ))
}
