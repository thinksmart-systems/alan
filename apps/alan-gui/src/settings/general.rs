//! General preferences: appearance, defaults for new projects, and the command line.

use std::path::PathBuf;

use nsh_core::prelude::*;
use nsh_ui_sdk::{AgentChoice, AgentViewExt, SelectParts, use_part};

use crate::agent_bridge::ids;
use crate::components::*;
use crate::host_runner::{LaunchMode, Posture, resolve_alan_bin};
use crate::state::{Store, ThemeMode};
use crate::update::{
    ALAN_GITHUB_URL, ALAN_RELEASES_URL, ALAN_WEBSITE_URL, ReleaseChannel, UpdatePolicy,
    open_external_url,
};

use super::{page_header, page_shell, section_head, setting_row, status_pill};

pub fn render(store: Store) -> View {
    let theme_parts = use_part::<SelectParts>(ids::SETTINGS_THEME);
    let launch_parts = use_part::<SelectParts>(ids::SETTINGS_LAUNCH_MODE);
    let posture_parts = use_part::<SelectParts>(ids::SETTINGS_POSTURE);
    let resolved_cli = resolve_alan_bin();
    let resolved_ok = resolved_cli.is_some();
    let resolved_text = resolved_cli
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "Not found. Reinstall Alan.app or run scripts/install-app.sh.".into());

    let local_bin = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|h| h.join(".local/bin/alan"));
    let symlink_ok = local_bin
        .as_ref()
        .is_some_and(|p| std::fs::symlink_metadata(p).is_ok());
    let symlink_text = local_bin
        .map(|p| {
            if symlink_ok {
                p.display().to_string()
            } else {
                format!("{} — run scripts/install-app.sh to link", p.display())
            }
        })
        .unwrap_or_else(|| "HOME is not set".into());

    let theme_bar = {
        let option = |label: &'static str, mode: ThemeMode, wire: &'static str| {
            let active = move || store.theme.get() == mode;
            if let Some(p) = &theme_parts {
                p.bind_option(segment_view(label, active), wire, label)
            } else {
                segment(label, active, move || store.set_theme(mode))
            }
        };
        let mut bar = segmented_bar()
            .child(option("System", ThemeMode::System, "system"))
            .child(option("Light", ThemeMode::Light, "light"))
            .child(option("Dark", ThemeMode::Dark, "dark"));
        if let Some(p) = &theme_parts {
            bar = p.bind_group(bar);
        }
        bar.agent_presence_target(ids::SETTINGS_THEME)
    };

    let appearance_group = column()
        .gap(px(0.0))
        .child(section_head("Appearance", None))
        .child(setting_row(
            "Theme",
            "System follows macOS. Motion follows the Reduce Motion accessibility setting.",
            theme_bar,
        ));

    let launch_bar = {
        let mut bar = segmented_bar()
            .child(if let Some(p) = &launch_parts {
                p.bind_option(
                    segment_view("Standard", move || {
                        store.default_mode.get() == LaunchMode::Fresh
                    }),
                    "fresh",
                    "Standard",
                )
            } else {
                segment(
                    "Standard",
                    move || store.default_mode.get() == LaunchMode::Fresh,
                    move || {
                        store.default_mode.set(LaunchMode::Fresh);
                        store.persist_prefs();
                    },
                )
            })
            .child(if let Some(p) = &launch_parts {
                p.bind_option(
                    segment_view("Ephemeral", move || {
                        store.default_mode.get() == LaunchMode::Ephemeral
                    }),
                    "ephemeral",
                    "Ephemeral",
                )
            } else {
                segment(
                    "Ephemeral",
                    move || store.default_mode.get() == LaunchMode::Ephemeral,
                    move || {
                        store.default_mode.set(LaunchMode::Ephemeral);
                        store.persist_prefs();
                    },
                )
            });
        if let Some(p) = &launch_parts {
            bar = p.bind_group(bar);
        }
        bar
    };

    let posture_bar = {
        let mut bar = segmented_bar();
        for mode in Posture::ALL {
            let selected = move || store.default_posture.get() == mode;
            let button = if let Some(p) = &posture_parts {
                p.bind_option(
                    segment_view(mode.label(), selected),
                    mode.to_wire(),
                    mode.label(),
                )
            } else {
                segment(mode.label(), selected, move || {
                    store.default_posture.set(mode);
                    store.persist_prefs();
                })
            };
            bar = bar.child(button.tooltip(crate::desktop::hint(mode.description())));
        }
        if let Some(p) = &posture_parts {
            bar = p.bind_group(bar);
        }
        bar
    };

    let mut enter = segmented_bar();
    for (label, steer) in [("Follow up", false), ("Steer", true)] {
        let selected = move || store.steer_on_return.get() == steer;
        enter = enter.child(
            segment(label, selected, move || {
                store.steer_on_return.set(steer);
                store.persist_prefs();
            })
            .accessible(true)
            .role(AccessibilityRole::Option)
            .label(format!("Return while running, {label}"))
            .accessibility_state(move || AccessibilityState {
                selected: selected(),
                ..Default::default()
            }),
        );
    }
    let shortcuts = column()
        .gap(px(0.))
        .child(section_head("Keyboard shortcuts", None))
        .child(setting_row(
            "Return while running",
            move || {
                if store.steer_on_return.get() {
                    "⌘↩  Follow up     ⇧↩  New line"
                } else {
                    "⌘↩  Steer     ⇧↩  New line"
                }
            },
            enter,
        ));

    let defaults_group = column()
        .gap(px(0.0))
        .child(section_head("New projects", None))
        .child(setting_row(
            "Session",
            "Standard keeps project history; ephemeral sessions are discarded on exit.",
            launch_bar,
        ))
        .child(hairline())
        .child(setting_row(
            "Approvals for new chats",
            move || store.default_posture.get().description(),
            posture_bar,
        ))
        .child(hairline())
        .child(setting_row(
            "Reopen workspaces",
            "Restore managed non-ephemeral tiles and drafts to their latest checkpoint on launch without replaying interrupted work.",
            crate::session_restore::reopen_toggle_row(store, false),
        ));

    let cli_group = column()
        .gap(px(0.0))
        .child(section_head("Command line", None))
        .child(
            row()
                .py(px(12.0))
                .gap(px(24.0))
                .child(
                    column()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(3.0))
                        .child(body("Bundled alan CLI").font_weight(FontWeight::MEDIUM))
                        .child(path(resolved_text)),
                )
                .child(status_pill(
                    if resolved_ok { "Ready" } else { "Missing" },
                    resolved_ok,
                )),
        )
        .child(hairline())
        .child(
            row()
                .py(px(12.0))
                .gap(px(24.0))
                .child(
                    column()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(3.0))
                        .child(body("alan on your PATH").font_weight(FontWeight::MEDIUM))
                        .child(path(symlink_text)),
                )
                .child(status_pill(
                    if symlink_ok { "Linked" } else { "Not linked" },
                    symlink_ok,
                )),
        );

    let updates_group = {
        let channel_bar = segmented_bar()
            .child(segment(
                ReleaseChannel::Stable.label(),
                move || store.update.with(|st| st.channel == ReleaseChannel::Stable),
                move || store.switch_update_channel(ReleaseChannel::Stable),
            ))
            .child(segment(
                ReleaseChannel::Beta.label(),
                move || store.update.with(|st| st.channel == ReleaseChannel::Beta),
                move || store.switch_update_channel(ReleaseChannel::Beta),
            ));

        let policy_bar = segmented_bar()
            .child(segment(
                UpdatePolicy::Manual.label(),
                move || store.update.with(|st| st.policy == UpdatePolicy::Manual),
                move || store.set_update_policy(UpdatePolicy::Manual),
            ))
            .child(segment(
                UpdatePolicy::AutoWhenIdle.label(),
                move || {
                    store
                        .update
                        .with(|st| st.policy == UpdatePolicy::AutoWhenIdle)
                },
                move || store.set_update_policy(UpdatePolicy::AutoWhenIdle),
            ));

        let policy_controls = row().gap(px(8.0)).child(policy_bar).child(when(
            move || store.update.with(|st| st.is_deferred_update()),
            move || {
                button("Cancel", Tone::Quiet, move || {
                    store.cancel_deferred_update();
                })
            },
        ));

        let action_control = dynamic(move || {
            let st = store.update.get();
            if let Some(ver) = st.applied_version {
                button(
                    format!("Restart to Apply v{ver}"),
                    Tone::Primary,
                    move || {
                        store.request_update_restart();
                    },
                )
            } else if st.applying {
                button("Installing…", Tone::Plain, || {})
            } else if st.checking {
                button("Checking…", Tone::Plain, || {})
            } else if let Some(notice) = st.notice {
                button(
                    format!("Install v{}", notice.latest_version),
                    Tone::Primary,
                    move || store.request_update_install(),
                )
            } else {
                button("Check for Updates", Tone::Plain, move || {
                    store.start_update_check(true);
                })
            }
        });

        column()
            .gap(px(0.0))
            .child(section_head("Updates & Release Channel", None))
            .child(setting_row(
                "Installed version",
                move || store.update.with(|st| st.subtitle()),
                row().gap(px(8.0)).child(channel_bar).child(action_control),
            ))
            .child(hairline())
            .child(setting_row(
                "Update policy",
                move || store.update_policy_subtitle(),
                policy_controls,
            ))
            .child(hairline())
            .child(
                row()
                    .py(px(10.0))
                    .gap(px(8.0))
                    .child(button("Website ↗", Tone::Quiet, || {
                        open_external_url(ALAN_WEBSITE_URL);
                    }))
                    .child(button("GitHub ↗", Tone::Quiet, || {
                        open_external_url(ALAN_GITHUB_URL);
                    }))
                    .child(button("Releases ↗", Tone::Quiet, || {
                        open_external_url(ALAN_RELEASES_URL);
                    })),
            )
    };

    page_shell(
        column()
            .child(page_header(
                "General",
                "Appearance, keyboard shortcuts, project defaults and updates.",
                view(),
            ))
            .child(appearance_group)
            .child(shortcuts)
            .child(defaults_group)
            .child(updates_group)
            .child(cli_group),
    )
}
