//! Top-bar Update pill, progress ring, and Update popover panel.

use super::{Store, surface::hint};
use crate::components::*;
use nsh_core::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdateIndicatorKind {
    Available,
    Applying(Option<u8>),
    ReadyToRestart,
    Deferred,
    Failed,
}

pub(crate) fn update_indicator_kind(st: &crate::update::UpdateState) -> UpdateIndicatorKind {
    if st.applied_version.is_some() {
        if st.pending_auto_restart {
            UpdateIndicatorKind::Deferred
        } else {
            UpdateIndicatorKind::ReadyToRestart
        }
    } else if st.applying {
        UpdateIndicatorKind::Applying(st.progress_percent.map(|p| p.min(100)))
    } else if st.last_error.is_some() {
        UpdateIndicatorKind::Failed
    } else if st.notice.is_some() {
        if st.is_deferred_update() {
            UpdateIndicatorKind::Deferred
        } else {
            UpdateIndicatorKind::Available
        }
    } else {
        UpdateIndicatorKind::Failed
    }
}

/// SVG arc path for a 16x16 circular progress ring (radius 6 centered at 8,8)
/// sweeping clockwise from 12 o'clock by `fraction` in `0.0..=1.0`.
pub(crate) fn progress_ring_arc_svg(fraction: f32) -> String {
    let clamped = fraction.clamp(0.06, 1.0);
    if clamped >= 0.999 {
        return "M8 2 A6 6 0 1 0 8 14 A6 6 0 1 0 8 2".to_owned();
    }
    let theta = clamped * std::f32::consts::TAU;
    let end_x = 8.0 + 6.0 * theta.sin();
    let end_y = 8.0 - 6.0 * theta.cos();
    let large_arc = u8::from(clamped > 0.5);
    format!("M8 2 A6 6 0 {large_arc} 1 {end_x:.3} {end_y:.3}")
}

/// Symmetric 4-segment indeterminate ring path (no fake determinate percentage).
pub(crate) const INDETERMINATE_RING_SVG: &str = "M8 2 A6 6 0 0 1 11 2.804 M14 8 A6 6 0 0 1 13.196 11 M8 14 A6 6 0 0 1 5 13.196 M2 8 A6 6 0 0 1 2.804 5";

pub(crate) fn progress_ring_svg(progress_percent: Option<u8>) -> String {
    match progress_percent {
        Some(pct) => progress_ring_arc_svg(pct.min(100) as f32 / 100.0),
        None => INDETERMINATE_RING_SVG.to_owned(),
    }
}

fn progress_ring(progress_percent: Option<u8>, klein: bool) -> View {
    const TRACK_SVG: &str = "M8 2 A6 6 0 1 0 8 14 A6 6 0 1 0 8 2";
    let arc_svg = progress_ring_svg(progress_percent);
    view().flex_shrink_0().child(
        canvas(move || {
            let track = if klein {
                hexa(0xffffff44)
            } else {
                ink::line_strong()
            };
            let fill = if klein { hex(0xffffff) } else { ink::accent() };
            Painter::new()
                .stroke_color(track)
                .line_width(1.6)
                .stroke_svg(TRACK_SVG)
                .stroke_color(fill)
                .line_width(1.6)
                .stroke_svg(&arc_svg)
        })
        .w(px(16.))
        .h(px(16.)),
    )
}

pub(super) fn update_popover(store: Store) -> View {
    const POPOVER_W: f32 = 336.;
    const TRACK_W: f32 = POPOVER_W - 28.;
    card()
        .w(px(POPOVER_W))
        .p(px(14.))
        .gap(px(12.))
        .border_color(ink::line_strong)
        .shadow(floating())
        .child(dynamic(move || {
            let st = store.update.get();
            let phase = st.popover_phase();
            let blockers = crate::update::idle_blockers(store);
            let is_idle = blockers.is_empty();
            type ColorFn = fn() -> Hsla;
            use crate::update::UpdatePopoverPhase as Phase;
            let (icon_path, icon_fg, icon_bg, heading): (
                &'static str,
                ColorFn,
                ColorFn,
                &'static str,
            ) = match phase {
                Phase::DeferredRestart => (
                    include_str!("../../assets/iconmcp/clock.path"),
                    ink::wait,
                    ink::warn_wash,
                    "Restart queued for idle",
                ),
                Phase::ReadyToRestart => (
                    include_str!("../../assets/iconmcp/refresh.path"),
                    ink::run,
                    ink::run_wash,
                    "Ready to restart",
                ),
                Phase::Applying => (
                    include_str!("../../assets/iconmcp/arrow-down.path"),
                    ink::accent,
                    ink::accent_wash,
                    "Downloading update",
                ),
                Phase::Checking => (
                    include_str!("../../assets/iconmcp/refresh.path"),
                    ink::accent,
                    ink::accent_wash,
                    "Checking for updates",
                ),
                Phase::Failed => (
                    include_str!("../../assets/iconmcp/arrow-up.path"),
                    ink::danger,
                    ink::danger_wash,
                    "Update failed",
                ),
                Phase::DeferredUpdate => (
                    include_str!("../../assets/iconmcp/clock.path"),
                    ink::wait,
                    ink::warn_wash,
                    "Update queued for idle",
                ),
                Phase::Available => (
                    include_str!("../../assets/iconmcp/arrow-up.path"),
                    ink::accent,
                    ink::accent_wash,
                    "Update available",
                ),
                Phase::UpToDate => (
                    include_str!("../../assets/iconmcp/check.path"),
                    ink::run,
                    ink::run_wash,
                    "Alan is up to date",
                ),
            };

            let target_version = st
                .applied_version
                .clone()
                .or_else(|| st.notice.as_ref().map(|n| n.latest_version.clone()));
            let release_url = st
                .notice
                .as_ref()
                .and_then(|n| n.release_url.clone())
                .or_else(|| {
                    target_version
                        .is_some()
                        .then(|| crate::update::ALAN_RELEASES_URL.to_owned())
                });

            let header = row()
                .items_center()
                .gap(px(10.))
                .child(
                    row()
                        .w(px(28.))
                        .h(px(28.))
                        .justify_center()
                        .rounded(px(R_SM))
                        .bg(icon_bg)
                        .flex_shrink_0()
                        .child(symbol_sized(icon_path, 15., icon_fg)),
                )
                .child(
                    column()
                        .flex_1()
                        .min_w(px(0.))
                        .gap(px(3.))
                        .child(body(heading).font_weight(FontWeight::SEMIBOLD))
                        .child(
                            row()
                                .gap(px(6.))
                                .child(tag_toned(st.channel.label(), ink::muted, ink::select))
                                .child(caption(format!("Current v{}", st.current_version))),
                        ),
                );

            let mut content = column().gap(px(10.)).child(header);

            if let Some(ver) = target_version {
                let mut version_row = row().gap(px(8.)).child(
                    mono_small(format!("v{ver}"))
                        .text_color(ink::text)
                        .flex_1()
                        .min_w(px(0.))
                        .truncate(),
                );
                if let Some(url) = release_url {
                    version_row = version_row.child(
                        row()
                            .gap(px(3.))
                            .px(px(6.))
                            .h(px(22.))
                            .rounded(px(R_SM))
                            .cursor_pointer()
                            .hover(|s| s.bg(ink::hover()))
                            .on_press(move || crate::update::open_external_url(&url))
                            .child(caption("Notes").text_color(ink::accent))
                            .child(symbol_sized(
                                include_str!("../../assets/iconmcp/arrow-up-right.path"),
                                11.,
                                ink::accent,
                            )),
                    );
                }
                content = content.child(
                    view()
                        .w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(R_SM))
                        .border_1()
                        .border_color(ink::line)
                        .bg(ink::well)
                        .child(version_row),
                );
            }

            if st.applying || st.checking {
                let stage = if st.checking {
                    format!("Checking {} channel…", st.channel.as_str())
                } else {
                    st.progress_stage.clone().unwrap_or_else(|| {
                        format!("Downloading and verifying {} update…", st.channel.as_str())
                    })
                };
                let pct = st.progress_percent.map(|p| p.min(100));
                let bar = if let Some(p) = pct {
                    let w = (TRACK_W * (p as f32 / 100.0)).max(6.0);
                    view()
                        .w_full()
                        .h(px(6.))
                        .rounded(px(3.))
                        .bg(ink::well)
                        .overflow_hidden()
                        .child(view().h_full().w(px(w)).rounded(px(3.)).bg(ink::accent))
                } else {
                    let mut dashes = row().w_full().h(px(6.)).gap(px(6.));
                    for _ in 0..4 {
                        dashes = dashes.child(
                            view()
                                .flex_1()
                                .h_full()
                                .rounded(px(3.))
                                .bg(ink::accent_wash),
                        );
                    }
                    dashes
                };
                let mut stage_row = row().gap(px(8.)).child(small(stage).flex_1().min_w(px(0.)));
                if let Some(p) = pct {
                    stage_row = stage_row.child(mono_small(format!("{p}%")).text_color(ink::text));
                } else {
                    stage_row = stage_row.child(caption("Working…"));
                }
                content = content.child(column().gap(px(6.)).child(stage_row).child(bar));
            } else if let Some(err) = st.last_error.clone() {
                content = content.child(
                    view()
                        .w_full()
                        .p(px(10.))
                        .rounded(px(R_SM))
                        .border_1()
                        .border_color(ink::danger)
                        .bg(ink::danger_wash)
                        .child(small(err).text_color(ink::danger)),
                );
            } else if st.is_deferred_update() {
                let status_note = if is_idle {
                    "Alan is idle and will continue after the quiet window completes.".to_string()
                } else {
                    format!(
                        "Waiting for idle: {}",
                        crate::update::format_blocker_summary(&blockers)
                    )
                };
                content = content.child(caption(status_note));
            } else if !is_idle && (st.notice.is_some() || st.applied_version.is_some()) {
                content = content.child(caption(format!(
                    "Active work: {}. Choose When idle to avoid interrupting.",
                    crate::update::format_blocker_summary(&blockers)
                )));
            }

            let actions = match phase {
                Phase::Applying | Phase::Checking => row()
                    .gap(px(8.))
                    .child(view().flex_1())
                    .child(button_sized("Hide", Tone::Quiet, BtnSize::Sm, move || {
                        store.close_update_popover();
                    })),
                Phase::DeferredRestart | Phase::ReadyToRestart => {
                    let mut r = row().gap(px(8.)).child(view().flex_1());
                    if phase == Phase::DeferredRestart {
                        r = r.child(button_sized(
                            "Cancel",
                            Tone::Quiet,
                            BtnSize::Sm,
                            move || store.cancel_deferred_update(),
                        ));
                    } else {
                        r = r.child(button_sized("Later", Tone::Quiet, BtnSize::Sm, move || {
                            store.close_update_popover();
                        }));
                        if !is_idle {
                            r = r.child(button_sized(
                                "When idle",
                                Tone::Plain,
                                BtnSize::Sm,
                                move || {
                                    store.queue_update_when_idle();
                                    store.close_update_popover();
                                },
                            ));
                        }
                    }
                    r.child(button_sized(
                        "Restart now",
                        Tone::Primary,
                        BtnSize::Sm,
                        move || {
                            store.close_update_popover();
                            store.restart_after_update();
                        },
                    ))
                }
                Phase::Failed => {
                    let has_notice = st.notice.is_some();
                    row()
                        .gap(px(8.))
                        .child(view().flex_1())
                        .child(button_sized(
                            "Dismiss",
                            Tone::Quiet,
                            BtnSize::Sm,
                            move || {
                                store.update.update(|u| u.last_error = None);
                                store.close_update_popover();
                            },
                        ))
                        .child(button_sized(
                            "Retry",
                            Tone::Primary,
                            BtnSize::Sm,
                            move || {
                                if has_notice {
                                    store.start_update_apply();
                                } else {
                                    store.start_update_check(false);
                                }
                            },
                        ))
                }
                Phase::DeferredUpdate | Phase::Available => {
                    let mut r = row().gap(px(8.)).child(view().flex_1());
                    if phase == Phase::DeferredUpdate {
                        r = r.child(button_sized(
                            "Cancel",
                            Tone::Quiet,
                            BtnSize::Sm,
                            move || store.cancel_deferred_update(),
                        ));
                    } else {
                        r = r.child(button_sized("Later", Tone::Quiet, BtnSize::Sm, move || {
                            store.close_update_popover();
                        }));
                        if !is_idle {
                            r = r.child(button_sized(
                                "When idle",
                                Tone::Plain,
                                BtnSize::Sm,
                                move || {
                                    store.queue_update_when_idle();
                                    store.close_update_popover();
                                },
                            ));
                        }
                    }
                    r.child(button_sized(
                        if phase == Phase::DeferredUpdate {
                            "Update now"
                        } else {
                            "Install update"
                        },
                        Tone::Primary,
                        BtnSize::Sm,
                        move || store.start_update_apply(),
                    ))
                }
                Phase::UpToDate => row()
                    .gap(px(8.))
                    .child(view().flex_1())
                    .child(button_sized("Done", Tone::Quiet, BtnSize::Sm, move || {
                        store.close_update_popover();
                    }))
                    .child(button_sized(
                        "Check again",
                        Tone::Plain,
                        BtnSize::Sm,
                        move || store.start_update_check(false),
                    )),
            };

            content.child(divider_h()).child(actions)
        }))
}

pub(super) fn update_pill(store: Store) -> View {
    let d = store.desktop;
    view().child(when(
        move || store.update.with(crate::update::UpdateState::has_pill),
        move || {
            row()
                .w(px(29.))
                .h(px(28.))
                .justify_center()
                .rounded(px(7.))
                .cursor_pointer()
                .bg(move || {
                    if d.menu.get() == Some("Update") {
                        d.frame_hover()
                    } else {
                        ink::clear()
                    }
                })
                .hover(move |s| s.bg(d.frame_hover()))
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label(move || store.update_pill_tooltip())
                .tooltip(hint(move || store.update_pill_tooltip()))
                .on_press(move || store.toggle_update_popover())
                .child(dynamic(move || {
                    let kind = store.update.with(update_indicator_kind);
                    let klein = d.look().klein;
                    match kind {
                        UpdateIndicatorKind::Applying(pct) => progress_ring(pct, klein),
                        UpdateIndicatorKind::Available => symbol(
                            include_str!("../../assets/iconmcp/arrow-up.path"),
                            move || {
                                if d.look().klein {
                                    d.on_frame()
                                } else {
                                    ink::accent()
                                }
                            },
                        ),
                        UpdateIndicatorKind::ReadyToRestart => symbol(
                            include_str!("../../assets/iconmcp/refresh.path"),
                            move || {
                                if d.look().klein {
                                    d.on_frame()
                                } else {
                                    ink::run()
                                }
                            },
                        ),
                        UpdateIndicatorKind::Deferred => {
                            symbol(include_str!("../../assets/iconmcp/clock.path"), move || {
                                if d.look().klein {
                                    hex(0xffdb91)
                                } else {
                                    ink::wait()
                                }
                            })
                        }
                        UpdateIndicatorKind::Failed => symbol(
                            include_str!("../../assets/iconmcp/arrow-up.path"),
                            move || {
                                if d.look().klein {
                                    hex(0xffb4b4)
                                } else {
                                    ink::danger()
                                }
                            },
                        ),
                    }
                }))
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::{
        INDETERMINATE_RING_SVG, UpdateIndicatorKind, progress_ring_arc_svg, progress_ring_svg,
        update_indicator_kind,
    };
    use crate::update::{ReleaseChannel, UpdateNotice, UpdateState};

    #[test]
    fn update_indicator_maps_states_and_progress_ring_arcs_cleanly() {
        let mut st = UpdateState {
            notice: Some(UpdateNotice {
                latest_version: "0.1.15-beta.20261223.345".into(),
                channel: ReleaseChannel::Beta,
                release_url: None,
            }),
            ..Default::default()
        };
        assert_eq!(update_indicator_kind(&st), UpdateIndicatorKind::Available);

        st.applying = true;
        st.progress_percent = Some(45);
        assert_eq!(
            update_indicator_kind(&st),
            UpdateIndicatorKind::Applying(Some(45))
        );

        st.progress_percent = None;
        assert_eq!(
            update_indicator_kind(&st),
            UpdateIndicatorKind::Applying(None)
        );

        st.applying = false;
        st.applied_version = Some("0.1.15-beta.20261223.345".into());
        assert_eq!(
            update_indicator_kind(&st),
            UpdateIndicatorKind::ReadyToRestart
        );

        st.pending_auto_restart = true;
        assert_eq!(update_indicator_kind(&st), UpdateIndicatorKind::Deferred);

        st.pending_auto_restart = false;
        st.applied_version = None;
        // Failed install while `notice` is still Some must report Failed (red), never Available.
        st.last_error = Some("install checksum mismatch".into());
        assert_eq!(update_indicator_kind(&st), UpdateIndicatorKind::Failed);
        st.notice = None;
        st.last_error = Some("network timeout".into());
        assert_eq!(update_indicator_kind(&st), UpdateIndicatorKind::Failed);

        // Unknown progress uses explicit indeterminate ring, never fake static 35%.
        assert_eq!(progress_ring_svg(None), INDETERMINATE_RING_SVG);
        assert_ne!(progress_ring_svg(None), progress_ring_arc_svg(0.35));
        // 25% sweeps clockwise from 12 o'clock (8,2) to 3 o'clock (14,8) with large_arc=0.
        assert_eq!(progress_ring_arc_svg(0.25), "M8 2 A6 6 0 0 1 14.000 8.000");
        assert_eq!(progress_ring_arc_svg(0.75), "M8 2 A6 6 0 1 1 2.000 8.000");
        assert_eq!(
            progress_ring_arc_svg(1.0),
            "M8 2 A6 6 0 1 0 8 14 A6 6 0 1 0 8 2"
        );
    }
}
