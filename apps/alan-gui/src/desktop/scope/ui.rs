//! Top-bar Namespace Switcher capsule and anchored two-level popover.

use nsh_core::prelude::*;
use nsh_ui_sdk::AgentViewExt;

use super::projection::{
    PeerFact, ScopeSnapshot, capsule_display, collect_active_domains_for_host,
    count_open_tiles_for_scope,
};
use super::store_bridge::{
    find_live_scoped_agent_for_project, preferred_boot_for_scope, snapshot_from_store,
    tile_matches_scope,
};
use super::{DomainKey, HostScope, NamespaceScope, PeerConnectionState, ScopeDotTone};
use crate::components::*;
use crate::desktop::Target;
use crate::state::{SettingsTab, Store};

const POPOVER_WIDTH: f32 = 332.0;

type ColorFn = fn() -> Hsla;

fn frame_dot_color(tone: ScopeDotTone, klein: bool) -> Hsla {
    if klein {
        match tone {
            ScopeDotTone::Run => hex(0x6ee7b7),
            ScopeDotTone::Wait => hex(0xffdb91),
            ScopeDotTone::Danger => hex(0xffb4b4),
            ScopeDotTone::Muted => hexa(0xffffff88),
        }
    } else {
        surface_dot_color(tone)
    }
}

fn surface_dot_color(tone: ScopeDotTone) -> Hsla {
    match tone {
        ScopeDotTone::Run => ink::run(),
        ScopeDotTone::Wait => ink::wait(),
        ScopeDotTone::Danger => ink::danger(),
        ScopeDotTone::Muted => ink::muted(),
    }
}

fn surface_status_color(tone: ScopeDotTone) -> Hsla {
    match tone {
        ScopeDotTone::Run => ink::run(),
        ScopeDotTone::Wait => ink::wait(),
        ScopeDotTone::Danger => ink::danger(),
        ScopeDotTone::Muted => ink::faint(),
    }
}

fn is_utility_target(target: &Target) -> bool {
    matches!(target, Target::Settings | Target::Welcome | Target::Home)
}

pub(crate) fn select_scope(
    store: Store,
    scope: Signal<NamespaceScope>,
    open: Signal<bool>,
    next: NamespaceScope,
) {
    open.set(false);
    scope.set(next.clone());
    store.desktop.menu.set(None);

    if matches!(next, NamespaceScope::All) {
        let restore_id = store.desktop.board.with_untracked(|b| {
            if b.active.is_some() {
                None
            } else {
                b.visible()
                    .find(|t| !is_utility_target(&t.target))
                    .or_else(|| b.visible().next())
                    .map(|t| t.id)
            }
        });
        if let Some(id) = restore_id {
            store.activate(id);
        }
    } else {
        let board = store.desktop.board;
        let current_matches = board.with_untracked(|b| {
            b.active
                .and_then(|id| b.tile(id))
                .filter(|t| !t.hidden && !is_utility_target(&t.target))
                .is_some_and(|t| untracked(|| tile_matches_scope(store, &t.target, &next)))
        });
        if !current_matches {
            let matching_id = board.with_untracked(|b| {
                b.visible()
                    .find(|t| {
                        !is_utility_target(&t.target)
                            && untracked(|| tile_matches_scope(store, &t.target, &next))
                    })
                    .map(|t| t.id)
            });
            if let Some(id) = matching_id {
                store.activate(id);
            } else if matches!(next, NamespaceScope::Host(HostScope::LocalVm)) {
                let (running, vm_boot) = store.workstation.with_untracked(|w| {
                    (
                        w.is_vm_running(),
                        w.status.as_ref().and_then(|s| s.boot_id.clone()),
                    )
                });
                let attached = vm_boot.as_deref().is_some_and(|b| {
                    store
                        .instances
                        .with_untracked(|list| list.iter().any(|i| i.key() == b))
                });
                if let Some(boot) = vm_boot
                    && attached
                {
                    store.select_instance(&boot);
                } else if running {
                    store.attach_workstation_vm();
                }
            } else if let NamespaceScope::Domain {
                host,
                domain: DomainKey::Project { key, .. },
            } = &next
                && let Some((boot, agent)) = find_live_scoped_agent_for_project(store, host, key)
            {
                store.open_agent(boot, agent, false);
            } else if let Some(boot) = preferred_boot_for_scope(store, &next)
                && let Some(agent) = store.instances.with_untracked(|list| {
                    list.iter()
                        .find(|i| i.key() == boot)
                        .map(|i| i.agent_path())
                })
                && untracked(|| {
                    tile_matches_scope(store, &Target::Agent(boot.clone(), agent), &next)
                })
            {
                store.select_instance(&boot);
            }
        }
    }
    store.desktop.reveal.update(|n| *n += 1);
}

/// Compact top-left Namespace & Machine switcher inside the 40pt System Bar.
pub(crate) fn switcher_capsule(
    store: Store,
    scope: Signal<NamespaceScope>,
    open: Signal<bool>,
) -> View {
    let d = store.desktop;
    let display = computed(move || {
        let snap = snapshot_from_store(store);
        let current = scope.get();
        let width = store.window_width.get();
        capsule_display(&snap, &current, width)
    });

    row()
        .cursor_pointer()
        .h(px(28.))
        .px(px(7.))
        .gap(px(5.))
        .rounded(px(7.))
        .max_w(px(220.))
        .bg(move || {
            if open.get() {
                d.frame_hover()
            } else {
                ink::clear()
            }
        })
        .hover(move |s| s.bg(d.frame_hover()))
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(move || format!("Namespace Switcher · {}", display.get().label))
        .tooltip(crate::desktop::hint(move || display.get().tooltip))
        .on_press(move || {
            let next = !open.get_untracked();
            if next {
                d.menu.set(None);
                d.agents_monitor.set(false);
            }
            open.set(next);
        })
        .agent_presence_target(crate::agent_bridge::ids::DESKTOP_SCOPE_OPEN)
        .child(dynamic(move || {
            let dot = display.get().dot;
            if let Some(tone) = dot {
                status_dot(7.0, move || frame_dot_color(tone, d.look().klein))
            } else {
                symbol_sized(
                    include_str!("../../../assets/iconmcp/layers.path"),
                    14.,
                    move || d.on_frame(),
                )
                .opacity(0.78)
            }
        }))
        .child(
            styled(
                move || display.get().label,
                ts::SMALL,
                17.,
                move || d.on_frame(),
            )
            .font_weight(FontWeight::NORMAL)
            .min_w(px(0.))
            .truncate(),
        )
        .child(
            symbol_sized(
                include_str!("../../../assets/iconmcp/chevron-down.path"),
                11.,
                move || d.on_frame(),
            )
            .opacity(0.68),
        )
}

fn check_slot(selected: bool) -> View {
    row()
        .w(px(14.))
        .h(px(14.))
        .justify_center()
        .flex_shrink_0()
        .child(if selected {
            symbol_sized(
                include_str!("../../../assets/iconmcp/check.path"),
                13.,
                ink::accent,
            )
        } else {
            view()
        })
}

fn count_badge(count: usize) -> View {
    if count == 0 {
        view()
    } else {
        view().flex_shrink_0().child(
            caption(count.to_string())
                .tabular_nums()
                .text_color(ink::muted),
        )
    }
}

fn status_caption(label: &'static str, tone: ScopeDotTone) -> View {
    view()
        .flex_shrink_0()
        .child(caption(label).text_color(move || surface_status_color(tone)))
}

fn compact_inline_action(
    label: &'static str,
    primary: bool,
    on_press: impl Fn() + 'static,
) -> View {
    let fg: ColorFn = if primary { ink::accent } else { ink::muted };
    let bg: ColorFn = if primary { ink::accent_wash } else { ink::well };
    let border: ColorFn = if primary {
        ink::accent_border
    } else {
        ink::line
    };
    row()
        .h(px(22.))
        .px(px(7.))
        .rounded(px(R_SM))
        .bg(bg)
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .flex_shrink_0()
        .hover(|s| s.bg(ink::select()))
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(label)
        .on_press(on_press)
        .child(styled(label, ts::CAPTION, 15., fg).font_weight(FontWeight::MEDIUM))
}

fn domain_icon_path(domain: &DomainKey) -> &'static str {
    match domain {
        DomainKey::Personal => include_str!("../../../assets/iconmcp/user.path"),
        DomainKey::Project { .. } => include_str!("../../../assets/iconmcp/folder.path"),
        DomainKey::Boot { .. } => include_str!("../../../assets/iconmcp/terminal.path"),
    }
}

fn render_domain_row(
    store: Store,
    scope: Signal<NamespaceScope>,
    open: Signal<bool>,
    active_scope: &NamespaceScope,
    host: &HostScope,
    domain: DomainKey,
    open_tiles: usize,
) -> View {
    let target_scope = NamespaceScope::Domain {
        host: host.clone(),
        domain: domain.clone(),
    };
    let selected = active_scope.same_scope(&target_scope);
    let bg: ColorFn = if selected {
        ink::accent_wash
    } else {
        ink::clear
    };
    let icon_fg: ColorFn = if selected { ink::accent } else { ink::muted };
    let label = domain.label().to_string();
    let icon = domain_icon_path(&domain);
    row()
        .w_full()
        .h(px(28.))
        .pl(px(22.))
        .pr(px(8.))
        .gap(px(7.))
        .rounded(px(R_SM))
        .cursor_pointer()
        .bg(bg)
        .hover(|s| s.bg(ink::hover()))
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(format!("Switch to {label}"))
        .on_press(move || select_scope(store, scope, open, target_scope.clone()))
        .child(check_slot(selected))
        .child(symbol_sized(icon, 13., icon_fg))
        .child(
            body(label)
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .flex_1()
                .min_w(px(0.))
                .truncate(),
        )
        .child(count_badge(open_tiles))
}

fn render_local_native_section(
    store: Store,
    scope: Signal<NamespaceScope>,
    open: Signal<bool>,
    active_scope: &NamespaceScope,
    heading: String,
    open_tiles: usize,
    domains: Vec<(DomainKey, usize)>,
) -> View {
    let local_host = HostScope::LocalNative;
    let host_scope = NamespaceScope::Host(local_host.clone());
    let selected = active_scope.same_scope(&host_scope);
    let bg: ColorFn = if selected {
        ink::accent_wash
    } else {
        ink::clear
    };
    let icon_fg: ColorFn = if selected { ink::accent } else { ink::text };
    let mut section = column().gap(px(2.)).child(
        row()
            .w_full()
            .h(px(30.))
            .px(px(8.))
            .gap(px(7.))
            .rounded(px(R_SM))
            .cursor_pointer()
            .bg(bg)
            .hover(|s| s.bg(ink::hover()))
            .accessible(true)
            .role(AccessibilityRole::Button)
            .label(format!("Switch to {heading}"))
            .on_press(move || select_scope(store, scope, open, host_scope.clone()))
            .child(check_slot(selected))
            .child(symbol_sized(
                include_str!("../../../assets/iconmcp/monitor.path"),
                14.,
                icon_fg,
            ))
            .child(
                body(heading)
                    .font_weight(FontWeight::MEDIUM)
                    .flex_1()
                    .min_w(px(0.))
                    .truncate(),
            )
            .child(count_badge(open_tiles)),
    );
    for (domain, count) in domains {
        section = section.child(render_domain_row(
            store,
            scope,
            open,
            active_scope,
            &local_host,
            domain,
            count,
        ));
    }
    section
}

fn render_peer_row(
    store: Store,
    scope: Signal<NamespaceScope>,
    open: Signal<bool>,
    active_scope: &NamespaceScope,
    snap: &ScopeSnapshot,
    peer: PeerFact,
) -> View {
    let host_scope = peer.host_scope();
    let target_scope = NamespaceScope::Host(host_scope.clone());
    let open_tiles = count_open_tiles_for_scope(snap, &target_scope);
    let domains = if peer.is_active_or_attached()
        || matches!(
            active_scope,
            NamespaceScope::Domain { host, .. } if host.same_host(&host_scope)
        ) {
        collect_active_domains_for_host(snap, &host_scope, active_scope, false)
    } else {
        Vec::new()
    };
    let selected = active_scope.same_scope(&target_scope);
    let bg: ColorFn = if selected {
        ink::accent_wash
    } else {
        ink::clear
    };
    let tone = peer.state.dot_tone(peer.inbound_connected);
    let status_text = peer.state.status_label(peer.inbound_connected);

    let mut selector = row()
        .flex_1()
        .min_w(px(0.))
        .h(px(30.))
        .px(px(8.))
        .gap(px(7.))
        .rounded(px(R_SM))
        .cursor_pointer()
        .bg(bg)
        .hover(|s| s.bg(ink::hover()))
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(format!("Switch to {} · {status_text}", peer.label))
        .on_press(move || select_scope(store, scope, open, target_scope.clone()))
        .child(check_slot(selected))
        .child(status_dot(7.0, move || surface_dot_color(tone)))
        .child(
            body(peer.label.clone())
                .font_weight(FontWeight::MEDIUM)
                .flex_1()
                .min_w(px(0.))
                .truncate(),
        )
        .child(status_caption(status_text, tone))
        .child(count_badge(open_tiles));

    if let Some(reason) = peer.offline_reason {
        selector = selector.tooltip(crate::desktop::hint(reason));
    }

    let pid = peer.peer_id;
    let lbl = peer.label;
    let lease = peer.lease_id;
    let action_btn = match peer.state {
        PeerConnectionState::Detached => compact_inline_action("Attach", true, move || {
            store.attach_remote_peer(pid.clone(), lbl.clone(), None);
        }),
        PeerConnectionState::Direct
        | PeerConnectionState::Relay
        | PeerConnectionState::Connecting
        | PeerConnectionState::Reconnecting => {
            compact_inline_action("Disconnect", false, move || {
                store.disconnect_remote_peer(&pid);
            })
        }
        PeerConnectionState::Offline => {
            if let Some(lease_id) = lease {
                compact_inline_action("Reconnect", true, move || {
                    store.attach_remote_peer(pid.clone(), lbl.clone(), Some(lease_id.clone()));
                })
            } else {
                compact_inline_action("Attach", true, move || {
                    store.attach_remote_peer(pid.clone(), lbl.clone(), None);
                })
            }
        }
    };

    let mut section = column().gap(px(2.)).child(
        row()
            .w_full()
            .gap(px(4.))
            .pr(px(4.))
            .child(selector)
            .child(action_btn),
    );
    for (domain, count) in domains {
        section = section.child(render_domain_row(
            store,
            scope,
            open,
            active_scope,
            &host_scope,
            domain,
            count,
        ));
    }
    section
}

fn render_popover_body(store: Store, scope: Signal<NamespaceScope>, open: Signal<bool>) -> View {
    let snap = snapshot_from_store(store);
    let active_scope = scope.get();
    let total_visible_tiles = snap.open_targets.len();
    let local_native_heading = format!("This {} · Host-Native", snap.local_device_label);
    let local_native_tiles =
        count_open_tiles_for_scope(&snap, &NamespaceScope::Host(HostScope::LocalNative));
    let local_native_domains =
        collect_active_domains_for_host(&snap, &HostScope::LocalNative, &active_scope, true);
    let vm = snap.vm.clone();
    let vm_attached = vm
        .boot_id
        .as_deref()
        .is_some_and(|b| snap.instances.iter().any(|i| i.boot_id == b));
    let vm_tiles = count_open_tiles_for_scope(&snap, &NamespaceScope::Host(HostScope::LocalVm));
    let vm_domains =
        collect_active_domains_for_host(&snap, &HostScope::LocalVm, &active_scope, false);
    let peers = snap.peers.clone();

    let all_selected = active_scope.same_scope(&NamespaceScope::All);
    let all_bg: ColorFn = if all_selected {
        ink::accent_wash
    } else {
        ink::clear
    };
    let all_icon: ColorFn = if all_selected { ink::accent } else { ink::text };

    let all_row = row()
        .w_full()
        .h(px(32.))
        .px(px(8.))
        .gap(px(7.))
        .rounded(px(R_SM))
        .cursor_pointer()
        .bg(all_bg)
        .hover(|s| s.bg(ink::hover()))
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label("Show All Namespaces")
        .on_press(move || select_scope(store, scope, open, NamespaceScope::All))
        .child(check_slot(all_selected))
        .child(symbol_sized(
            include_str!("../../../assets/iconmcp/layers.path"),
            14.,
            all_icon,
        ))
        .child(
            body("All Namespaces")
                .font_weight(FontWeight::MEDIUM)
                .flex_1()
                .min_w(px(0.))
                .truncate(),
        )
        .child(count_badge(total_visible_tiles));

    let vm_host_scope = NamespaceScope::Host(HostScope::LocalVm);
    let vm_selected = active_scope.same_scope(&vm_host_scope);
    let vm_bg: ColorFn = if vm_selected {
        ink::accent_wash
    } else {
        ink::clear
    };
    let vm_tone = vm.dot_tone();
    let vm_status_text = vm.status_label();
    let vm_heading = format!("Local VM · {}", vm.name);
    let mut vm_selector = row()
        .flex_1()
        .min_w(px(0.))
        .h(px(30.))
        .px(px(8.))
        .gap(px(7.))
        .rounded(px(R_SM))
        .cursor_pointer()
        .bg(vm_bg)
        .hover(|s| s.bg(ink::hover()))
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(format!("Switch to {vm_heading} · {vm_status_text}"))
        .on_press(move || select_scope(store, scope, open, vm_host_scope.clone()))
        .child(check_slot(vm_selected))
        .child(status_dot(7.0, move || surface_dot_color(vm_tone)))
        .child(
            body(vm_heading)
                .font_weight(FontWeight::MEDIUM)
                .flex_1()
                .min_w(px(0.))
                .truncate(),
        )
        .child(status_caption(vm_status_text, vm_tone))
        .child(count_badge(vm_tiles));
    if let Some(tip) = vm.detail {
        vm_selector = vm_selector.tooltip(crate::desktop::hint(tip));
    }
    let vm_boot_for_open = vm.boot_id;
    let vm_actions = if vm.busy_label.is_some() {
        row()
            .gap(px(4.))
            .child(compact_inline_action("Cancel", false, move || {
                store.cancel_workstation_operation()
            }))
    } else if vm.fail_closed_blocked || vm.substrate_unavailable {
        row()
            .gap(px(4.))
            .child(compact_inline_action("Setup", false, move || {
                open.set(false);
                store.open_settings_tab(SettingsTab::Workstation);
            }))
    } else if vm.running {
        row()
            .gap(px(4.))
            .child(compact_inline_action("Open", true, move || {
                if let Some(boot) = vm_boot_for_open.as_deref()
                    && vm_attached
                {
                    select_scope(store, scope, open, NamespaceScope::Host(HostScope::LocalVm));
                    store.select_instance(boot);
                } else {
                    open.set(false);
                    scope.set(NamespaceScope::Host(HostScope::LocalVm));
                    store.attach_workstation_vm();
                }
            }))
            .child(compact_inline_action("Stop", false, move || {
                store.stop_workstation_vm();
            }))
    } else {
        row()
            .gap(px(4.))
            .child(compact_inline_action("Boot", true, move || {
                store.boot_workstation_vm()
            }))
    };
    let mut vm_section = column().gap(px(2.)).child(
        row()
            .w_full()
            .gap(px(4.))
            .pr(px(4.))
            .child(vm_selector)
            .child(vm_actions),
    );
    for (domain, count) in vm_domains {
        vm_section = vm_section.child(render_domain_row(
            store,
            scope,
            open,
            &active_scope,
            &HostScope::LocalVm,
            domain,
            count,
        ));
    }

    let mut list = column()
        .gap(px(6.))
        .p(px(6.))
        .child(all_row)
        .child(divider_h())
        .child(
            column()
                .gap(px(4.))
                .child(view().px(px(8.)).pt(px(2.)).child(group_label("Local")))
                .child(render_local_native_section(
                    store,
                    scope,
                    open,
                    &active_scope,
                    local_native_heading,
                    local_native_tiles,
                    local_native_domains,
                ))
                .child(vm_section),
        )
        .child(divider_h());

    if peers.is_empty() {
        list = list.child(
            row()
                .w_full()
                .h(px(30.))
                .px(px(8.))
                .gap(px(8.))
                .rounded(px(R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(ink::hover()))
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label("Alan Anywhere · Pair another device")
                .on_press(move || {
                    open.set(false);
                    store.open_settings_tab(SettingsTab::Remote);
                })
                .child(symbol_sized(
                    include_str!("../../../assets/iconmcp/globe.path"),
                    13.,
                    ink::muted,
                ))
                .child(
                    small("Alan Anywhere · Pair another device…")
                        .flex_1()
                        .min_w(px(0.))
                        .truncate(),
                ),
        );
    } else {
        let mut remote_section = column().gap(px(4.)).child(
            view()
                .px(px(8.))
                .pt(px(2.))
                .child(group_label("Alan Anywhere")),
        );
        for peer in peers {
            remote_section = remote_section.child(render_peer_row(
                store,
                scope,
                open,
                &active_scope,
                &snap,
                peer,
            ));
        }
        list = list.child(remote_section);
    }

    let footer = row()
        .w_full()
        .px(px(8.))
        .py(px(6.))
        .gap(px(8.))
        .child(
            row()
                .h(px(24.))
                .px(px(6.))
                .gap(px(5.))
                .rounded(px(R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(ink::hover()))
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label("Pair Device")
                .on_press(move || {
                    open.set(false);
                    store.open_settings_tab(SettingsTab::Remote);
                })
                .child(symbol_sized(
                    include_str!("../../../assets/iconmcp/plus.path"),
                    12.,
                    ink::accent,
                ))
                .child(
                    styled("Pair Device…", ts::SMALL, 17., ink::accent)
                        .font_weight(FontWeight::MEDIUM),
                ),
        )
        .child(view().flex_1())
        .child(
            row()
                .h(px(24.))
                .px(px(6.))
                .gap(px(5.))
                .rounded(px(R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(ink::hover()))
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label("Workstation Settings")
                .on_press(move || {
                    open.set(false);
                    store.open_settings_tab(SettingsTab::Workstation);
                })
                .child(symbol_sized(
                    include_str!("../../../assets/iconmcp/sliders.path"),
                    12.,
                    ink::muted,
                ))
                .child(small("Workstation…")),
        );

    column()
        .gap(px(0.))
        .child(scroll().max_h(px(420.)).child(list))
        .child(divider_h())
        .child(footer)
}

/// Two-level Namespace & Machine switcher popover anchored beneath the top-left capsule.
///
/// Safe to mount unconditionally inside the workspace overlay layer: when `open` is `false`,
/// the wrapper uses `PointerEvents::BoxNone` and intercepts no pointer input.
pub(crate) fn switcher_popover(
    store: Store,
    scope: Signal<NamespaceScope>,
    open: Signal<bool>,
) -> View {
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(when(
            move || open.get(),
            move || {
                let panel = card()
                    .w(px(POPOVER_WIDTH))
                    .border_color(ink::line_strong)
                    .shadow(floating())
                    .child(dynamic(move || render_popover_body(store, scope, open)));
                view()
                    .absolute()
                    .inset_0()
                    .child(
                        view()
                            .absolute()
                            .inset_0()
                            .on_press(move || open.set(false)),
                    )
                    .child(
                        panel
                            .absolute()
                            .top(px(4.))
                            .left(crate::desktop::monitor_left),
                    )
            },
        ))
}
