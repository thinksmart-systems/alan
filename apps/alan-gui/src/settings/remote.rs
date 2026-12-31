//! Settings → Remote (`ADR-0072` M2): opt-in Remote Reachability toggle with live AC
//! sleep-guard status, QR / pairing-code display, paired-peer allowlist with one-click
//! Revoke, and Remote Host Attachment over `aP`.

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::{InputParts, SwitchParts, use_part};

use crate::agent_bridge::ids;
use crate::components::*;
use crate::remote::{
    PairedPeerDto, PairingRole, PairingTokenDto, RemoteAttachPhase, SleepGuardState,
};
use crate::state::Store;

use super::{page_header, page_shell, pill_tag, section_head, setting_row, status_pill};

fn qr_card(store: Store, token: PairingTokenDto) -> View {
    let svg_path = token.qr_svg_path.clone();
    let qr_size = token.qr_size;
    let encoded = token.token.clone();
    let copy_token = encoded.clone();
    let copy_cmd = token.cli_join_command();
    let is_owner_mobile = token.is_owner_mobile();
    let role_badge = token.role_label();
    let pairing_hint = if is_owner_mobile {
        "Scan this QR code in Alan iOS to pair as Owner Mobile.".to_string()
    } else if token.role == "owner_companion" {
        "On your Owner Companion Mac, paste this token or run the CLI command with --companion."
            .to_string()
    } else {
        crate::platform_chrome::PlatformChrome::current().remote_pairing_hint()
    };
    let ttl_label = if token.ttl_secs >= 60 {
        format!(
            "Single-use · expires in {} min",
            token.ttl_secs.div_ceil(60)
        )
    } else {
        format!("Single-use · expires in {}s", token.ttl_secs)
    };

    let qr_graphic = if qr_size > 0 && !svg_path.is_empty() {
        let render_px = 168.0_f32;
        let scale = render_px / (qr_size as f32);
        view()
            .p(px(12.0))
            .rounded(px(R_MD))
            .border_1()
            .border_color(ink::line_strong)
            .bg(hex(0xffffff))
            .flex_shrink_0()
            .child(
                canvas(move || {
                    Painter::new()
                        .scale(scale, scale)
                        .fill_color(hex(0x000000))
                        .fill_svg(&svg_path)
                })
                .w(px(render_px))
                .h(px(render_px)),
            )
    } else {
        view()
    };

    card().p(px(16.0)).gap(px(14.0)).child(
        row().items_start().gap(px(16.0)).child(qr_graphic).child(
            column()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(8.0))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(body("Pairing QR & Token").font_weight(FontWeight::SEMIBOLD))
                        .child(pill_tag(role_badge, true))
                        .child(pill_tag(ttl_label, true)),
                )
                .child(small(pairing_hint))
                .child(
                    view()
                        .w_full()
                        .p(px(10.0))
                        .rounded(px(R_MD))
                        .border_1()
                        .border_color(ink::line)
                        .bg(ink::well)
                        .child(mono_small(encoded).text_color(ink::text)),
                )
                .child(
                    row()
                        .gap(px(8.0))
                        .child(button_sized(
                            "Copy Token",
                            Tone::Primary,
                            BtnSize::Sm,
                            move || {
                                drop(set_clipboard_text(copy_token.clone()));
                                store.toast.set(Some(("Copied pairing token".into(), true)));
                            },
                        ))
                        .child(if is_owner_mobile {
                            view()
                        } else {
                            button_sized("Copy CLI Command", Tone::Plain, BtnSize::Sm, move || {
                                drop(set_clipboard_text(copy_cmd.clone()));
                                store.toast.set(Some((
                                    "Copied `alan remote pair --join` command".into(),
                                    true,
                                )));
                            })
                        })
                        .child(view().flex_1())
                        .child(button_sized("Clear", Tone::Quiet, BtnSize::Sm, move || {
                            store.clear_remote_pairing_token();
                        })),
                ),
        ),
    )
}

fn peer_row(store: Store, peer: PairedPeerDto, idx: usize) -> View {
    let peer_id = peer.peer_id.clone();
    let label = peer.device_label.clone();
    let short = peer.short_id();
    let role_label = peer.role_label();
    let relay_text = peer.relay_url.as_deref().unwrap_or("default relay");
    let meta = if let Some(seen) = peer.last_seen_at.as_deref() {
        format!("{short} · {relay_text} · last seen {seen}")
    } else if !peer.paired_at.is_empty() {
        format!("{short} · {relay_text} · paired {}", peer.paired_at)
    } else {
        format!("{short} · {relay_text}")
    };

    let pid_for_status = peer_id.clone();
    let pid_for_actions = peer_id.clone();
    let label_for_actions = label.clone();
    let pid_for_revoke = peer_id.clone();
    let label_for_revoke = label.clone();

    let status_badges = dynamic(move || {
        let (connected, attachment) = store.remote.with(|r| {
            (
                r.is_peer_connected(&pid_for_status),
                r.attachment_for_peer(&pid_for_status).cloned(),
            )
        });
        let mut r = row().gap(px(6.0));
        if connected {
            r = r.child(status_pill("Inbound active", true));
        }
        if let Some(att) = attachment {
            match att.phase {
                RemoteAttachPhase::Connecting => {
                    r = r.child(warn_pill("Connecting…"));
                }
                RemoteAttachPhase::Attached {
                    transport_path,
                    lease_id,
                    ..
                } => {
                    r = r.child(status_pill(format!("Attached · {transport_path}"), true));
                    r = r.child(pill_tag(lease_id, false));
                }
                RemoteAttachPhase::Reconnecting { lease_id, .. } => {
                    r = r.child(warn_pill(format!("Reconnecting · {lease_id}")));
                }
                RemoteAttachPhase::Offline {
                    lease_id, reason, ..
                } => {
                    let pill = danger_pill(match lease_id {
                        Some(id) => format!("Offline · {id}"),
                        None => "Offline".to_string(),
                    })
                    .tooltip(crate::desktop::hint(reason));
                    r = r.child(pill);
                }
            }
        }
        r
    });

    let attach_controls = dynamic(move || {
        let attachment = store
            .remote
            .with(|r| r.attachment_for_peer(&pid_for_actions).cloned());
        let pid = pid_for_actions.clone();
        let lbl = label_for_actions.clone();
        match attachment.map(|a| a.phase) {
            None => button_sized("Attach", Tone::Primary, BtnSize::Xs, move || {
                store.attach_remote_peer(pid.clone(), lbl.clone(), None);
            }),
            Some(RemoteAttachPhase::Connecting | RemoteAttachPhase::Reconnecting { .. }) => {
                button_sized("Connecting…", Tone::Plain, BtnSize::Xs, || {})
            }
            Some(RemoteAttachPhase::Attached { boot_id, .. }) => {
                let open_boot = boot_id;
                let disc_pid = pid;
                row()
                    .gap(px(6.0))
                    .child(button_sized(
                        "Open",
                        Tone::Primary,
                        BtnSize::Xs,
                        move || {
                            store.select_instance(&open_boot);
                        },
                    ))
                    .child(button_sized(
                        "Disconnect",
                        Tone::Plain,
                        BtnSize::Xs,
                        move || store.disconnect_remote_peer(&disc_pid),
                    ))
            }
            Some(RemoteAttachPhase::Offline { lease_id, .. }) => {
                let re_pid = pid.clone();
                let re_lbl = lbl.clone();
                let fresh_pid = pid.clone();
                let fresh_lbl = lbl;
                let disc_pid = pid;
                let mut actions = row().gap(px(6.0));
                if let Some(lease) = lease_id {
                    actions = actions.child(button_sized(
                        "Reconnect",
                        Tone::Primary,
                        BtnSize::Xs,
                        move || {
                            store.attach_remote_peer(
                                re_pid.clone(),
                                re_lbl.clone(),
                                Some(lease.clone()),
                            )
                        },
                    ));
                    actions = actions.child(button_sized(
                        "Fresh Attach",
                        Tone::Plain,
                        BtnSize::Xs,
                        move || {
                            store.attach_remote_peer(fresh_pid.clone(), fresh_lbl.clone(), None)
                        },
                    ));
                } else {
                    actions = actions.child(button_sized(
                        "Retry",
                        Tone::Primary,
                        BtnSize::Xs,
                        move || {
                            store.attach_remote_peer(fresh_pid.clone(), fresh_lbl.clone(), None)
                        },
                    ));
                }
                actions.child(button_sized(
                    "Dismiss",
                    Tone::Quiet,
                    BtnSize::Xs,
                    move || {
                        store.disconnect_remote_peer(&disc_pid);
                    },
                ))
            }
        }
    });

    let revoke_btn = button_sized("Revoke", Tone::Danger, BtnSize::Xs, move || {
        let pid = pid_for_revoke.clone();
        let lbl = label_for_revoke.clone();
        store.request_confirm(
            format!("Revoke {lbl}?"),
            format!(
                "Immediately removes `{lbl}` from the local Host Store allowlist, closes its Iroh connection, and terminates its active remote Process lineage."
            ),
            "Revoke Peer",
            move || store.revoke_remote_peer(pid.clone(), lbl.clone()),
        );
    });

    let offline_detail = dynamic(move || {
        let reason = store.remote.with(|r| {
            r.attachment_for_peer(&peer_id)
                .and_then(|att| match &att.phase {
                    RemoteAttachPhase::Offline { reason, .. } => Some(reason.clone()),
                    _ => None,
                })
        });
        match reason {
            Some(msg) => view()
                .pb(px(10.0))
                .child(caption(format!("Last error: {msg}")).text_color(ink::danger)),
            None => view(),
        }
    });

    column()
        .gap(px(0.0))
        .child(when(move || idx > 0, hairline))
        .child(
            row()
                .py(px(12.0))
                .gap(px(10.0))
                .child(
                    column()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(3.0))
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(body(label).font_weight(FontWeight::MEDIUM))
                                .child(pill_tag(role_label, false)),
                        )
                        .child(path(meta))
                        .child(status_badges),
                )
                .child(row().gap(px(8.0)).child(attach_controls).child(revoke_btn)),
        )
        .child(offline_detail)
}

pub fn render(store: Store) -> View {
    let reach_parts = use_part::<SwitchParts>(ids::SETTINGS_REMOTE_REACHABILITY);
    let join_parts = use_part::<InputParts>(ids::SETTINGS_REMOTE_JOIN_TOKEN);

    let reachability_toggle = {
        let is_on = move || store.remote.with(|r| r.status.enabled);
        let off_btn = if let Some(p) = &reach_parts {
            p.bind_off_trigger(segment_view("Off", move || !is_on()), "Off")
        } else {
            segment(
                "Off",
                move || !is_on(),
                move || {
                    if is_on() {
                        store.toggle_remote_reachability(false);
                    }
                },
            )
        };
        let on_btn = if let Some(p) = &reach_parts {
            p.bind_on_trigger(segment_view("Reachable", is_on), "Reachable")
        } else {
            segment("Reachable", is_on, move || {
                if !is_on() {
                    store.toggle_remote_reachability(true);
                }
            })
        };
        segmented_bar().child(off_btn).child(on_btn)
    };

    let status_strip = dynamic(move || {
        let (enabled, host_running, sleep_guard, paired_count, connected, leases) =
            store.remote.with(|r| {
                (
                    r.status.enabled,
                    r.status.host_running,
                    r.status.sleep_assertion,
                    r.paired_peer_count(),
                    r.status.connected_peers.len(),
                    r.status.active_lease_count,
                )
            });
        let reach_pill = if enabled {
            status_pill("Reachable", true)
        } else if host_running {
            status_pill("Disabled", false)
        } else {
            status_pill("Host stopped", false)
        };
        let sleep_pill = match sleep_guard {
            SleepGuardState::Active => status_pill(sleep_guard.label(), true),
            SleepGuardState::SkippedOnBattery => warn_pill(sleep_guard.label()),
            SleepGuardState::Disabled | SleepGuardState::UnsupportedPlatform => {
                status_pill(sleep_guard.label(), false)
            }
        };
        let mut r = row()
            .gap(px(6.0))
            .child(reach_pill)
            .child(sleep_pill)
            .child(pill_tag(format!("{paired_count} paired"), paired_count > 0));
        if enabled {
            r = r.child(pill_tag(
                format!("{connected} connected · {leases} lease(s)"),
                connected > 0,
            ));
        }
        r
    });

    let reachability_group = column()
        .gap(px(0.0))
        .child(small("Attach to work on a machine. Mount brings a resource here. Export shares one with a peer. Each needs its own access.").text_color(ink::muted))
        .child(section_head(
            "Remote Reachability",
            Some("Opt-in · Iroh QUIC aP"),
        ))
        .child(setting_row(
            "Accept remote attachments",
            move || {
                store.remote.with(|r| {
                    if r.status.enabled {
                        "Paired devices can attach over encrypted Iroh QUIC (`alan/ap/1`). On AC power, idle system sleep is prevented.".to_string()
                    } else if r.status.host_running {
                        crate::platform_chrome::PlatformChrome::current().remote_disabled_copy()
                    } else {
                        "Disabled by default. Turning on starts the canonical Alan host with Remote Reachability enabled.".to_string()
                    }
                })
            },
            reachability_toggle,
        ))
        .child(view().pb(px(10.0)).child(status_strip))
        .child(hairline())
        .child(
            row()
                .py(px(12.0))
                .gap(px(12.0))
                .child(
                    column()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(body("Host Ed25519 NodeId").font_weight(FontWeight::MEDIUM))
                        .child(path(move || {
                            store.remote.with(|r| {
                                r.effective_node_id()
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| "Loading Host Store identity…".to_string())
                            })
                        })),
                )
                .child(button_sized("Copy NodeId", Tone::Plain, BtnSize::Xs, move || {
                    if let Some(id) = store
                        .remote
                        .with_untracked(|r| r.effective_node_id().map(ToString::to_string))
                    {
                        drop(set_clipboard_text(id));
                        store
                            .toast
                            .set(Some(("Copied Host NodeId".into(), true)));
                    }
                })),
        );

    let pair_group = column()
        .gap(px(12.0))
        .child(section_head(
            "Pair a Device",
            Some("Zero-account Ed25519 · alan/pair/1"),
        ))
        .child(setting_row(
            "Device role for QR & token",
            move || {
                match store.remote.with(|r| r.pair_role) {
                    PairingRole::Standard => {
                        "Standard peer access (least privilege). Choose Alan iOS when pairing from iPhone."
                            .to_string()
                    }
                    PairingRole::OwnerMobile => {
                        "Authorizes Alan iOS (`owner_mobile`) to scan this QR code for mobile yield and wake."
                            .to_string()
                    }
                    PairingRole::OwnerCompanion => {
                        "Authorizes an Owner Companion Mac (`owner_companion`) with companion bridge authority."
                            .to_string()
                    }
                }
            },
            row().gap(px(6.0)).children(PairingRole::ALL.into_iter().map(move |role| {
                dynamic(move || {
                    let selected = store.remote.with(|r| r.pair_role == role);
                    button_sized(
                        role.short_label(),
                        if selected { Tone::Primary } else { Tone::Plain },
                        BtnSize::Xs,
                        move || store.set_remote_pairing_role(role),
                    )
                })
            })),
        ))
        .child(setting_row(
            crate::platform_chrome::PlatformChrome::current().remote_share_heading(),
            move || {
                store.remote.with(|r| {
                    if r.status.enabled {
                        "Generate a short-lived single-use QR code and pairing token for another device.".to_string()
                    } else {
                        "Enable Remote Reachability above before generating a pairing code.".to_string()
                    }
                })
            },
            button_sized(
                move || {
                    if store.remote.with(|r| r.pairing.is_some()) {
                        "Regenerate QR"
                    } else {
                        "Generate Pairing QR"
                    }
                },
                Tone::Primary,
                BtnSize::Sm,
                move || {
                    if store.remote.with_untracked(|r| r.status.enabled) {
                        store.generate_remote_pairing_token();
                    } else {
                        store.toast.set(Some((
                            "Enable Remote Reachability first to generate a pairing token.".into(),
                            false,
                        )));
                    }
                },
            ),
        ))
        .child(dynamic(move || {
            match store.remote.with(|r| r.pairing.clone()) {
                Some(token) => qr_card(store, token),
                None => view(),
            }
        }))
        .child(hairline())
        .child(
            column()
                .pt(px(2.0))
                .gap(px(8.0))
                .child(body("Pair with another device").font_weight(FontWeight::MEDIUM))
                .child(small(
                    "Paste an `alan-pair-v1:...` token generated on another Alan host to add mutual Ed25519 trust.",
                ))
                .child(
                    row()
                        .items_center()
                        .gap(px(8.0))
                        .items_center()
                        .cursor_pointer()
                        .on_press(move || {
                            store
                                .remote
                                .update(|r| r.join_as_companion = !r.join_as_companion);
                        })
                        .child(
                            view()
                                .w(px(15.0))
                                .h(px(15.0))
                                .rounded(px(4.0))
                                .border_1()
                                .border_color(move || {
                                    if store.remote.with(|r| r.join_as_companion) {
                                        ink::accent()
                                    } else {
                                        ink::line_strong()
                                    }
                                })
                                .bg(move || {
                                    if store.remote.with(|r| r.join_as_companion) {
                                        ink::accent()
                                    } else {
                                        ink::well()
                                    }
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    text(move || {
                                        if store.remote.with(|r| r.join_as_companion) {
                                            "✓"
                                        } else {
                                            ""
                                        }
                                    })
                                    .text_size(px(11.0))
                                    .text_color(ink::card),
                                ),
                        )
                        .child(small("Pair as Primary-Mac Owner Companion (allows opt-in /mnt/term)")),
                )
                .child(
                    row()
                        .gap(px(8.0))
                        .child(
                            view()
                                .flex()
                                .flex_col()
                                .justify_center()
                                .flex_1()
                                .min_w(px(0.0))
                                .h(px(32.0))
                                .px(px(10.0))
                                .rounded(px(R_SM))
                                .border_1()
                                .border_color(ink::line_strong)
                                .bg(ink::well)
                                .child({
                                    let inp = input()
                                        .placeholder("alan-pair-v1:<host_node_id>:<nonce>:<relay>")
                                        .value(move || store.remote.with(|r| r.join_token_draft.clone()))
                                        .on_submit(move |v: &str| {
                                            store.join_remote_peer(v.to_string());
                                        });
                                    if let Some(p) = &join_parts {
                                        p.bind_text_input(inp)
                                    } else {
                                        inp.on_change(move |v: &str| {
                                            store.remote.update(|r| r.join_token_draft = v.to_string());
                                        })
                                    }
                                }),
                        )
                        .child(button_sized("Pair Device", Tone::Primary, BtnSize::Md, move || {
                            let token = store
                                .remote
                                .with_untracked(|r| r.join_token_draft.clone());
                            store.join_remote_peer(token);
                        })),
                ),
        );

    let peers_group = column()
        .gap(px(0.0))
        .child(section_head(
            "Paired Peers & Remote Attachment",
            Some("Local Host Store allowlist"),
        ))
        .child(when(
            move || store.remote.with(|r| r.peers.is_empty()),
            || {
                view().py(px(16.0)).child(small(
                    "No paired remote devices yet. Generate a pairing QR above or paste a token from another device.",
                ))
            },
        ))
        .child(each(
            move || store.remote.with(|r| r.peers.clone()),
            |p: &PairedPeerDto| p.peer_id.clone(),
            move |peer, idx| peer_row(store, peer.get(), idx.get()),
        ));

    let error_banner = dynamic(move || match store.remote.with(|r| r.last_error.clone()) {
        Some(err) => card()
            .p(px(12.0))
            .border_color(ink::danger)
            .bg(ink::danger_wash)
            .child(
                row()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(small(err).text_color(ink::danger)),
                    )
                    .child(button_sized(
                        "Dismiss",
                        Tone::Quiet,
                        BtnSize::Xs,
                        move || {
                            store.remote.update(|r| r.last_error = None);
                        },
                    )),
            ),
        None => view(),
    });

    page_shell(
        column()
            .child(page_header(
                "Remote",
                "Zero-account peer-to-peer aP access over Iroh QUIC with local Ed25519 allowlists.",
                button_sized(
                    move || {
                        if store.remote.with(|r| r.is_busy()) {
                            "Syncing…"
                        } else {
                            "Refresh"
                        }
                    },
                    Tone::Plain,
                    BtnSize::Xs,
                    move || store.refresh_remote(),
                ),
            ))
            .child(error_banner)
            .child(reachability_group)
            .child(pair_group)
            .child(peers_group),
    )
}
