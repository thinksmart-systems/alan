//! General preferences: appearance, defaults for new projects, and the command line.

use std::path::Path;

use nsh_core::prelude::*;
use nsh_ui_sdk::{AgentChoice, SelectParts, use_part};

use crate::agent_bridge::ids;
use crate::components::*;
use crate::host_runner::{LaunchMode, Posture, resolve_alan_bin};
use crate::integrations::CliLinkStatus;
use crate::platform_chrome::PlatformChrome;
use crate::state::Store;
use crate::update::{
    ALAN_GITHUB_URL, ALAN_RELEASES_URL, ALAN_WEBSITE_URL, ReleaseChannel, UpdatePolicy,
    open_external_url,
};

use super::{page_header, page_shell, section_head, setting_row, status_pill};

fn cli_path_row_summary(
    chrome: PlatformChrome,
    resolved_cli: Option<&Path>,
    link_status: Option<&CliLinkStatus>,
) -> (&'static str, bool, String) {
    if !chrome.supports_app_bundle_relaunch {
        return match resolved_cli {
            Some(p) => ("Ready", true, p.display().to_string()),
            None => ("Missing", false, chrome.cli_install_hint.to_string()),
        };
    }
    match link_status {
        Some(CliLinkStatus::Linked { link_path, .. }) => {
            ("Linked", true, link_path.display().to_string())
        }
        Some(CliLinkStatus::Drifted {
            link_path,
            actual_target: Some(actual),
            ..
        }) => (
            "Drifted",
            false,
            format!(
                "{} -> {} (relink in Settings → Integrations)",
                link_path.display(),
                actual.display()
            ),
        ),
        Some(CliLinkStatus::Drifted {
            link_path,
            actual_target: None,
            ..
        }) => (
            "Drifted",
            false,
            format!(
                "{} is a standalone file (relink in Settings → Integrations)",
                link_path.display()
            ),
        ),
        Some(CliLinkStatus::Missing { link_path, .. }) => (
            "Not linked",
            false,
            format!(
                "{} — link in Settings → Integrations or run scripts/install-app.sh",
                link_path.display()
            ),
        ),
        Some(CliLinkStatus::BundleUnavailable { link_path, .. }) => (
            "Unavailable",
            false,
            format!("{} — {}", link_path.display(), chrome.cli_install_hint),
        ),
        None => ("Not linked", false, "HOME is not set".into()),
    }
}

pub fn render(store: Store) -> View {
    let launch_parts = use_part::<SelectParts>(ids::SETTINGS_LAUNCH_MODE);
    let posture_parts = use_part::<SelectParts>(ids::SETTINGS_POSTURE);
    let chrome = PlatformChrome::current();
    let resolved_cli = resolve_alan_bin();
    let resolved_ok = resolved_cli.is_some();
    let resolved_text = resolved_cli
        .as_deref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| chrome.cli_install_hint.into());

    let cli_link_status = crate::integrations::inspect_cli_link();
    let (symlink_badge, symlink_ok, symlink_text) =
        cli_path_row_summary(chrome, resolved_cli.as_deref(), cli_link_status.as_ref());

    let appearance_group = super::look::appearance(store);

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
                    format!(
                        "{}  Follow up     {}  New line",
                        chrome.mod_return(),
                        chrome.shift_return()
                    )
                } else {
                    format!(
                        "{}  Steer     {}  New line",
                        chrome.mod_return(),
                        chrome.shift_return()
                    )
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
            "Off by default while canonical-host rollout resume is unavailable. When enabled, saved workspaces reopen as Start Fresh recovery cards on launch.",
            crate::session_restore::reopen_toggle_row(store, false),
        ));

    let cli_title = if chrome.supports_app_bundle_relaunch {
        "Bundled alan CLI"
    } else {
        "alan CLI"
    };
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
                        .child(body(cli_title).font_weight(FontWeight::MEDIUM))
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
                .child(status_pill(symlink_badge, symlink_ok)),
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

        let check_controls = row()
            .gap(px(8.0))
            .child(when(
                move || store.update.with(crate::update::UpdateState::has_pill),
                move || {
                    button_sized("View update", Tone::Quiet, BtnSize::Sm, move || {
                        store.open_update_popover();
                    })
                },
            ))
            .child(button_sized(
                move || {
                    if store.update.with(|st| st.checking) {
                        "Checking…"
                    } else {
                        "Check for updates"
                    }
                },
                Tone::Plain,
                BtnSize::Sm,
                move || store.start_update_check(true),
            ));

        column()
            .gap(px(0.0))
            .child(section_head("Updates & Release Channel", None))
            .child(setting_row(
                "Current version",
                move || store.update.with(|st| st.compact_version_status()),
                check_controls,
            ))
            .child(hairline())
            .child(setting_row(
                "Release channel",
                "Stable receives vetted releases; Beta receives early previews.",
                channel_bar,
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn cli_path_row_summary_uses_inspect_cli_link_on_macos_and_platform_chrome_copy_on_linux() {
        let mac = PlatformChrome::macos();
        let linux = PlatformChrome::linux();
        let link = PathBuf::from("/Users/test/.local/bin/alan");
        let bundle = PathBuf::from("/Applications/Alan.app/Contents/Resources/bin/alan");

        let (badge, ok, text) = cli_path_row_summary(
            mac,
            Some(&bundle),
            Some(&CliLinkStatus::Linked {
                link_path: link.clone(),
                target_path: bundle.clone(),
            }),
        );
        assert_eq!((badge, ok), ("Linked", true));
        assert_eq!(text, link.display().to_string());

        let (badge, ok, text) = cli_path_row_summary(
            mac,
            Some(&bundle),
            Some(&CliLinkStatus::Drifted {
                link_path: link.clone(),
                actual_target: Some(PathBuf::from("/opt/other/alan")),
                expected_target: bundle.clone(),
            }),
        );
        assert_eq!((badge, ok), ("Drifted", false));
        assert!(text.contains("Settings → Integrations"));

        let (badge, ok, text) = cli_path_row_summary(
            mac,
            Some(&bundle),
            Some(&CliLinkStatus::Drifted {
                link_path: link,
                actual_target: None,
                expected_target: bundle.clone(),
            }),
        );
        assert_eq!((badge, ok), ("Drifted", false));
        assert!(text.contains("standalone file"));

        // Linux never leaks macOS `scripts/install-app.sh` or `Alan.app` copy.
        let (badge, ok, text) = cli_path_row_summary(linux, None, None);
        assert_eq!((badge, ok), ("Missing", false));
        assert_eq!(text, linux.cli_install_hint);
        assert!(!text.contains("scripts/install-app.sh"));
        assert!(!text.contains("Alan.app"));

        let linux_bin = PathBuf::from("/usr/local/bin/alan");
        let (badge, ok, text) = cli_path_row_summary(linux, Some(&linux_bin), None);
        assert_eq!((badge, ok), ("Ready", true));
        assert_eq!(text, "/usr/local/bin/alan");
    }
}
