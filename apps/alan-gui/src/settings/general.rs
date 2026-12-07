//! General & Sound preferences: mechanical acoustics, bundled CLI health, and launch defaults.

use std::path::PathBuf;

use nsh_core::prelude::*;
use nsh_ui_nsh::{SelectParts, SwitchParts, use_part};

use crate::agent_bridge::ids;
use crate::components::{
    column, hairline, hex, path, row, segment, segment_view, segmented_bar, small,
};
use crate::host_runner::{LaunchMode, Posture, resolve_alan_bin};
use crate::state::{RackLayout, Store, StyleEdition, ThemeMode};
use crate::{hardware, tactile};

use super::{page_header, page_shell, section_head, setting_row, status_pill};

pub fn render(store: Store) -> View {
    let theme_parts = use_part::<SwitchParts>(ids::SETTINGS_THEME);
    let style_parts = use_part::<SelectParts>(ids::SETTINGS_STYLE);
    let rack_parts = use_part::<SelectParts>(ids::RACK_LAYOUT);
    let sound_parts = use_part::<SwitchParts>(ids::SETTINGS_SOUND);
    let launch_parts = use_part::<SelectParts>(ids::SETTINGS_LAUNCH_MODE);
    let posture_parts = use_part::<SelectParts>(ids::SETTINGS_POSTURE);
    let resolved_cli = resolve_alan_bin();
    let resolved_ok = resolved_cli.is_some();
    let resolved_text = resolved_cli
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| {
            "Not found (bundle Alan.app/Contents/Resources/bin/alan or run scripts/install-app.sh)"
                .into()
        });

    let local_bin = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|h| h.join(".local/bin/alan"));
    let symlink_ok = local_bin
        .as_ref()
        .is_some_and(|p| std::fs::symlink_metadata(p).is_ok());
    let symlink_text = local_bin
        .map(|p| {
            if symlink_ok {
                format!("{} (linked)", p.display())
            } else {
                format!("{} (run scripts/install-app.sh to link)", p.display())
            }
        })
        .unwrap_or_else(|| "HOME unset".into());

    let reduced = reduce_motion();

    let style_bar = {
        let mut bar = segmented_bar()
            .child(if let Some(p) = &style_parts {
                p.bind_option(
                    segment_view("Field", move || store.style.get() == StyleEdition::Field),
                    "field",
                    "Field",
                )
            } else {
                segment(
                    "Field",
                    move || store.style.get() == StyleEdition::Field,
                    move || store.style.set(StyleEdition::Field),
                )
            })
            .child(if let Some(p) = &style_parts {
                p.bind_option(
                    segment_view("Swiss", move || store.style.get() == StyleEdition::Swiss),
                    "swiss",
                    "Swiss",
                )
            } else {
                segment(
                    "Swiss",
                    move || store.style.get() == StyleEdition::Swiss,
                    move || store.style.set(StyleEdition::Swiss),
                )
            });
        if let Some(p) = &style_parts {
            bar = p.bind_group(bar);
        }
        bar
    };

    let theme_bar = segmented_bar()
        .child(segment(
            "Field Silver",
            move || store.theme.get() == ThemeMode::Light,
            {
                let tp = theme_parts.clone();
                move || {
                    if let Some(p) = &tp {
                        let _ = p.set_checked(false);
                    } else {
                        store.theme.set(ThemeMode::Light);
                    }
                }
            },
        ))
        .child(segment(
            "Field Black",
            move || store.theme.get() == ThemeMode::Dark,
            {
                let tp = theme_parts.clone();
                move || {
                    if let Some(p) = &tp {
                        let _ = p.set_checked(true);
                    } else {
                        store.theme.set(ThemeMode::Dark);
                    }
                }
            },
        ));

    let rack_bar = {
        let mut bar = segmented_bar()
            .child(if let Some(p) = &rack_parts {
                p.bind_option(
                    segment_view("Side", move || store.rack_layout.get() == RackLayout::Side),
                    "side",
                    "Side",
                )
            } else {
                segment(
                    "Side",
                    move || store.rack_layout.get() == RackLayout::Side,
                    move || store.set_rack_layout(RackLayout::Side),
                )
            })
            .child(if let Some(p) = &rack_parts {
                p.bind_option(
                    segment_view("Top", move || store.rack_layout.get() == RackLayout::Top),
                    "top",
                    "Top",
                )
            } else {
                segment(
                    "Top",
                    move || store.rack_layout.get() == RackLayout::Top,
                    move || store.set_rack_layout(RackLayout::Top),
                )
            });
        if let Some(p) = &rack_parts {
            bar = p.bind_group(bar);
        }
        bar
    };

    let sound_bar = segmented_bar()
        .child(segment("On", move || store.sound_enabled.get(), {
            let sp = sound_parts.clone();
            move || {
                if let Some(p) = &sp {
                    let _ = p.set_checked(true);
                } else if !store.sound_enabled.get_untracked() {
                    store.toggle_sound();
                }
            }
        }))
        .child(segment("Muted", move || !store.sound_enabled.get(), {
            let sp = sound_parts.clone();
            move || {
                if let Some(p) = &sp {
                    let _ = p.set_checked(false);
                } else if store.sound_enabled.get_untracked() {
                    store.toggle_sound();
                }
            }
        }));

    let feedback_group = column()
        .gap(px(0.0))
        .child(section_head("Appearance & Feedback", None))
        .child(setting_row(
            "Surface Finish",
            "Field Silver (light aluminum) or Field Black (matte obsidian)",
            row()
                .gap(px(10.0))
                .child(
                    row()
                        .gap(px(4.0))
                        .child(hardware::finish_swatch(
                            false,
                            move || store.theme.get() == ThemeMode::Light,
                            move || {
                                store.theme.set(ThemeMode::Light);
                                store.persist_prefs();
                            },
                        ))
                        .child(hardware::finish_swatch(
                            true,
                            move || store.theme.get() == ThemeMode::Dark,
                            move || {
                                store.theme.set(ThemeMode::Dark);
                                store.persist_prefs();
                            },
                        )),
                )
                .child(theme_bar),
        ))
        .child(hairline())
        .child(setting_row(
            "Design Style",
            "Field (SF Mono · Signal Orange) or Swiss (SF Pro · Klein Blue)",
            row()
                .gap(px(10.0))
                .child(
                    row()
                        .gap(px(4.0))
                        .child(hardware::accent_swatch(
                            hex(0xf24e1e),
                            move || store.style.get() == StyleEdition::Field,
                            move || {
                                store.style.set(StyleEdition::Field);
                                store.persist_prefs();
                            },
                        ))
                        .child(hardware::accent_swatch(
                            hex(0x002fa7),
                            move || store.style.get() == StyleEdition::Swiss,
                            move || {
                                store.style.set(StyleEdition::Swiss);
                                store.persist_prefs();
                            },
                        )),
                )
                .child(style_bar),
        ))
        .child(hairline())
        .child(setting_row(
            "Project Sidebar",
            "Show projects in the left sidebar (Side) or top strip (Top)",
            rack_bar,
        ))
        .child(hairline())
        .child(setting_row(
            "Mechanical click sound",
            "Subtle 18ms acoustic switch click & speaker grille",
            row()
                .gap(px(10.0))
                .child(hardware::speaker_grille(12, 3, 4.5, 0.95, move || {
                    tactile::play(tactile::Click::Confirm);
                }))
                .child(sound_bar),
        ))
        .child(hairline())
        .child(setting_row(
            "Continuity motion & haptics",
            if reduced {
                "macOS Reduce Motion is active — using crisp 150ms crossfades."
            } else {
                "100–220ms GPU transform glides paired with Force Touch haptics."
            },
            status_pill(if reduced { "Reduced" } else { "Active" }, !reduced),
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
                    move || store.default_mode.set(LaunchMode::Fresh),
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
                    move || store.default_mode.set(LaunchMode::Ephemeral),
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
                    move || store.default_posture.set(Posture::Governed),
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
                    move || store.default_posture.set(Posture::Smart),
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
                    move || store.default_posture.set(Posture::Trusted),
                )
            });
        if let Some(p) = &posture_parts {
            bar = p.bind_group(bar);
        }
        bar
    };

    let defaults_group = column()
        .gap(px(0.0))
        .child(section_head("Default Project Launch", None))
        .child(setting_row(
            "Session mode",
            "Default launch behavior when opening a project folder",
            launch_bar,
        ))
        .child(hairline())
        .child(setting_row(
            "Trust posture",
            "Governance policy applied to newly opened app-hosted projects",
            posture_bar,
        ));

    let cli_group = column()
        .gap(px(0.0))
        .child(section_head("CLI & Installation", None))
        .child(
            row()
                .py(px(14.0))
                .gap(px(18.0))
                .child(
                    column()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(3.0))
                        .child(small("Bundled alan CLI").font_weight(FontWeight::MEDIUM))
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
                .py(px(14.0))
                .gap(px(18.0))
                .child(
                    column()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(3.0))
                        .child(small("Terminal PATH symlink").font_weight(FontWeight::MEDIUM))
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
                "General & Sound",
                "Tactile acoustics, motion preferences, launch posture, and bundled CLI paths.",
                view(),
            ))
            .child(feedback_group)
            .child(defaults_group)
            .child(cli_group),
    )
}
