//! Graceful empty-scope workspace banner when a selected Namespace has zero visible tiles.

use nsh_core::prelude::*;

use super::projection::{ScopeSnapshot, scope_display_label};
use super::store_bridge::{new_environment_for_scope, snapshot_from_store};
use super::{HostScope, NamespaceScope, PeerConnectionState};
use crate::components::*;
use crate::desktop::Target;
use crate::state::{SettingsTab, Store};

fn empty_banner_shell(heading: String, subtitle: String, actions: View) -> View {
    view()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .p(px(24.))
        .child(
            column()
                .items_center()
                .max_w(px(420.))
                .gap(px(10.))
                .child(symbol_sized(
                    include_str!("../../../assets/iconmcp/layers.path"),
                    22.,
                    ink::muted,
                ))
                .child(title(heading))
                .child(small(subtitle))
                .child(view().pt(px(6.)).child(actions)),
        )
}

fn new_chat_and_show_all(
    store: Store,
    label: &str,
    scope_for_new: NamespaceScope,
    show_all: View,
) -> View {
    row()
        .gap(px(8.))
        .child(button(
            format!("New chat in {label}"),
            Tone::Primary,
            move || match new_environment_for_scope(store, &scope_for_new) {
                Ok(env) => store.open_tile(Target::Blank(env), true),
                Err(msg) => store.toast.set(Some((msg, false))),
            },
        ))
        .child(show_all)
}

fn empty_scope_content(
    store: Store,
    scope: Signal<NamespaceScope>,
    snap: &ScopeSnapshot,
    current: NamespaceScope,
) -> View {
    let label = scope_display_label(snap, &current);
    let show_all = button("Show All Namespaces", Tone::Plain, move || {
        super::ui::select_scope(store, scope, store.desktop.scope_open, NamespaceScope::All);
    });

    match &current {
        NamespaceScope::Host(HostScope::LocalVm)
        | NamespaceScope::Domain {
            host: HostScope::LocalVm,
            ..
        } if !snap.vm.running => {
            let (subtitle, primary) = if snap.vm.fail_closed_blocked
                || snap.vm.substrate_unavailable
            {
                let msg = snap.vm.detail.clone().unwrap_or_else(|| {
                    "Local VM virtualization substrate is unavailable on this machine.".to_string()
                });
                (
                    msg,
                    button("Workstation Settings", Tone::Primary, move || {
                        store.open_settings_tab(SettingsTab::Workstation);
                    }),
                )
            } else {
                (
                    "Local VM Workstation is stopped. Boot it to open isolated VM sessions."
                        .to_string(),
                    button("Boot Local VM", Tone::Primary, move || {
                        store.boot_workstation_vm();
                    }),
                )
            };
            empty_banner_shell(
                format!("No open windows in {label}"),
                subtitle,
                row().gap(px(8.)).child(primary).child(show_all),
            )
        }
        NamespaceScope::Host(HostScope::LocalVm)
        | NamespaceScope::Domain {
            host: HostScope::LocalVm,
            ..
        } if snap.vm.running
            && snap.vm.has_endpoint
            && snap
                .vm
                .boot_id
                .as_deref()
                .is_none_or(|b| !snap.instances.iter().any(|i| i.boot_id == b)) =>
        {
            empty_banner_shell(
                format!("No open windows in {label}"),
                "Local VM Workstation is running. Attach over aP to open its session.".to_string(),
                row()
                    .gap(px(8.))
                    .child(button("Attach Local VM", Tone::Primary, move || {
                        store.attach_workstation_vm();
                    }))
                    .child(show_all),
            )
        }
        NamespaceScope::Host(HostScope::RemotePeer { peer_id, .. })
        | NamespaceScope::Domain {
            host: HostScope::RemotePeer { peer_id, .. },
            ..
        } => {
            if let Some(peer) = snap.peers.iter().find(|p| p.peer_id == *peer_id) {
                match peer.state {
                    PeerConnectionState::Detached => {
                        let pid = peer.peer_id.clone();
                        let lbl = peer.label.clone();
                        let btn_label = format!("Attach {}", peer.label);
                        return empty_banner_shell(
                            format!("No open windows in {label}"),
                            "Other namespaces continue running safely while you attach."
                                .to_string(),
                            row()
                                .gap(px(8.))
                                .child(button(btn_label, Tone::Primary, move || {
                                    store.attach_remote_peer(pid.clone(), lbl.clone(), None);
                                }))
                                .child(show_all),
                        );
                    }
                    PeerConnectionState::Offline => {
                        let pid = peer.peer_id.clone();
                        let lbl = peer.label.clone();
                        let lease = peer.lease_id.clone();
                        let reason = peer
                            .offline_reason
                            .clone()
                            .unwrap_or_else(|| format!("{} is currently offline.", peer.label));
                        let btn_label = if lease.is_some() {
                            "Reconnect"
                        } else {
                            "Retry Attach"
                        };
                        return empty_banner_shell(
                            format!("No open windows in {label}"),
                            reason,
                            row()
                                .gap(px(8.))
                                .child(button(btn_label, Tone::Primary, move || {
                                    store.attach_remote_peer(
                                        pid.clone(),
                                        lbl.clone(),
                                        lease.clone(),
                                    );
                                }))
                                .child(show_all),
                        );
                    }
                    PeerConnectionState::Connecting | PeerConnectionState::Reconnecting => {
                        return empty_banner_shell(
                            format!("Connecting to {label}…"),
                            "Other namespaces remain active in the background.".to_string(),
                            row().gap(px(8.)).child(show_all),
                        );
                    }
                    PeerConnectionState::Attached
                    | PeerConnectionState::Direct
                    | PeerConnectionState::Relay => {
                        if let Some(boot_id) = peer.boot_id.clone() {
                            let btn_label = format!("Open {}", peer.label);
                            return empty_banner_shell(
                                format!("No open windows in {label}"),
                                "Other namespaces continue running safely in the background."
                                    .to_string(),
                                row()
                                    .gap(px(8.))
                                    .child(button(btn_label, Tone::Primary, move || {
                                        store.select_instance(&boot_id);
                                    }))
                                    .child(show_all),
                            );
                        }
                    }
                }
            }
            empty_banner_shell(
                format!("No open windows in {label}"),
                "Other namespaces continue running safely in the background.".to_string(),
                row().gap(px(8.)).child(show_all),
            )
        }
        _ => empty_banner_shell(
            format!("No open windows in {label}"),
            "Open chats in other namespaces are still running safely.".to_string(),
            new_chat_and_show_all(store, &label, current, show_all),
        ),
    }
}

/// Graceful workspace fallback rendered when the active [`NamespaceScope`] has zero matching tiles.
pub(crate) fn empty_scope_banner(store: Store, scope: Signal<NamespaceScope>) -> View {
    view().flex().flex_1().child(dynamic(move || {
        let snap = snapshot_from_store(store);
        let current = scope.get();
        empty_scope_content(store, scope, &snap, current)
    }))
}
