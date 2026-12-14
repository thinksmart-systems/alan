//! General preferences: appearance, defaults for new projects, and the command line.

use std::path::PathBuf;

use nsh_core::prelude::*;
use nsh_ui_sdk::{SelectParts, use_part};

use crate::agent_bridge::ids;
use crate::components::*;
use crate::host_runner::{LaunchMode, Posture, resolve_alan_bin};
use crate::state::{Store, ThemeMode};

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
        bar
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
        let mut bar = segmented_bar()
            .child(if let Some(p) = &posture_parts {
                p.bind_option(
                    segment_view("Governed", move || {
                        store.default_posture.get() == Posture::Governed
                    }),
                    "governed",
                    "Governed",
                )
            } else {
                segment(
                    "Governed",
                    move || store.default_posture.get() == Posture::Governed,
                    move || {
                        store.default_posture.set(Posture::Governed);
                        store.persist_prefs();
                    },
                )
            })
            .child(if let Some(p) = &posture_parts {
                p.bind_option(
                    segment_view("Smart", move || {
                        store.default_posture.get() == Posture::Smart
                    }),
                    "smart",
                    "Smart",
                )
            } else {
                segment(
                    "Smart",
                    move || store.default_posture.get() == Posture::Smart,
                    move || {
                        store.default_posture.set(Posture::Smart);
                        store.persist_prefs();
                    },
                )
            })
            .child(if let Some(p) = &posture_parts {
                p.bind_option(
                    segment_view("Trusted", move || {
                        store.default_posture.get() == Posture::Trusted
                    }),
                    "trusted",
                    "Trusted",
                )
            } else {
                segment(
                    "Trusted",
                    move || store.default_posture.get() == Posture::Trusted,
                    move || {
                        store.default_posture.set(Posture::Trusted);
                        store.persist_prefs();
                    },
                )
            });
        if let Some(p) = &posture_parts {
            bar = p.bind_group(bar);
        }
        bar
    };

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
            "Trust posture",
            "Governed asks before effects outside the sandbox; Smart lets a reviewer approve \
             routine effects; Trusted never asks.",
            posture_bar,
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

    page_shell(
        column()
            .child(page_header(
                "General",
                "Appearance, defaults for new projects, and the command line.",
                view(),
            ))
            .child(appearance_group)
            .child(defaults_group)
            .child(cli_group),
    )
}
