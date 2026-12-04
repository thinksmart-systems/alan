//! General & Sound preferences: mechanical acoustics, bundled CLI health, and defaults.

use std::path::PathBuf;

use nsh_core::prelude::*;

use crate::components::{
    Tone, body, button, card, column, divider_h, path, row, section, segment, segmented_bar, small,
};
use crate::host_runner::{LaunchMode, Posture, resolve_alan_bin};
use crate::state::Store;
use crate::tactile;

pub fn render(store: Store) -> View {
    let sound_card = card()
        .p(px(14.0))
        .gap(px(10.0))
        .child(section("Tactile Acoustics & Motion"))
        .child(divider_h())
        .child(
            row()
                .gap(px(8.0))
                .child(body("Mechanical click sound (buttons & toggles)"))
                .child(view().flex_1())
                .child(button("Test click", Tone::Plain, move || {
                    tactile::play(tactile::Click::Confirm);
                }))
                .child(button(
                    move || {
                        if store.sound_enabled.get() {
                            "Enabled (Mute)"
                        } else {
                            "Muted (Enable)"
                        }
                    },
                    Tone::Primary,
                    move || store.toggle_sound(),
                )),
        )
        .child(small(move || {
            if reduce_motion() {
                "macOS Reduce Motion is active: animations automatically use a 150ms fade."
            } else {
                "Continuity motion active: 100-220ms compositor transforms with Force Touch haptics."
            }
        }));

    let resolved_cli = resolve_alan_bin()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| {
            "Not found (bundle Alan.app/Contents/MacOS/alan or install via scripts/install-app.sh)"
                .into()
        });
    let local_bin_status = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|h| h.join(".local/bin/alan"))
        .map(|p| match std::fs::symlink_metadata(&p) {
            Ok(_) => format!("{} (present)", p.display()),
            Err(_) => format!(
                "{} (not linked yet — run scripts/install-app.sh)",
                p.display()
            ),
        })
        .unwrap_or_else(|| "HOME unset".into());

    let cli_card = card()
        .p(px(14.0))
        .gap(px(6.0))
        .child(section("CLI & App Installation"))
        .child(divider_h())
        .child(small(
            "Resolved alan CLI binary used for managed hosts, Quartermaster, routing, and memory:",
        ))
        .child(path(resolved_cli))
        .child(small("User PATH symlink:"))
        .child(path(local_bin_status));

    let defaults_card = card()
        .p(px(14.0))
        .gap(px(10.0))
        .child(section("Default Project Launch"))
        .child(divider_h())
        .child(
            row()
                .gap(px(8.0))
                .child(small("Session mode"))
                .child(view().flex_1())
                .child(
                    segmented_bar()
                        .child(segment(
                            "Resume",
                            move || store.default_mode.get() == LaunchMode::Resume,
                            move || store.default_mode.set(LaunchMode::Resume),
                        ))
                        .child(segment(
                            "Fresh",
                            move || store.default_mode.get() == LaunchMode::Fresh,
                            move || store.default_mode.set(LaunchMode::Fresh),
                        )),
                ),
        )
        .child(
            row()
                .gap(px(8.0))
                .child(small("Trust posture"))
                .child(view().flex_1())
                .child(
                    segmented_bar()
                        .child(segment(
                            "Governed",
                            move || store.default_posture.get() == Posture::Governed,
                            move || store.default_posture.set(Posture::Governed),
                        ))
                        .child(segment(
                            "Smart",
                            move || store.default_posture.get() == Posture::Smart,
                            move || store.default_posture.set(Posture::Smart),
                        ))
                        .child(segment(
                            "Trusted",
                            move || store.default_posture.get() == Posture::Trusted,
                            move || store.default_posture.set(Posture::Trusted),
                        )),
                ),
        );

    let body_view = column()
        .gap(px(12.0))
        .p(px(18.0))
        .child(sound_card)
        .child(cli_card)
        .child(defaults_card);

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(body_view))
}
