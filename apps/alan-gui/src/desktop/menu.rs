use super::{Store, Target, instance, layout::Environment, namespace, surface::hint};
use crate::{components::*, platform_chrome::PlatformChrome};
use nsh_core::prelude::*;
pub(crate) fn menu(store: Store, name: &'static str) -> View {
    let d = store.desktop;
    let chrome = PlatformChrome::current();
    let item = move |label: &str, detail: String, click: fn(Store)| {
        row()
            .gap(px(12.))
            .px(px(11.))
            .h(px(30.))
            .rounded(px(R_SM))
            .cursor_pointer()
            .hover(|s| s.bg(ink::accent_wash()))
            .on_press(move || {
                d.menu.set(None);
                click(store);
                d.reveal.update(|n| *n += 1);
            })
            .child(body(label.to_owned()).flex_1().min_w(px(0.)).truncate())
            .child(small(detail).text_color(ink::muted))
    };
    if name == "Update" {
        return view()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .w_full()
            .h_full()
            .child(
                view()
                    .absolute()
                    .w_full()
                    .h_full()
                    .on_press(move || d.menu.set(None)),
            )
            .child(update_popover(store).absolute().top(px(6.)).right(px(14.)));
    }
    let env = store.new_environment();
    let bound = env != Environment::Home;
    let project = match &env {
        Environment::Boot(k) => instance(store, k).and_then(|i| i.project_name),
        Environment::Project(_) => Some(super::blank::label(store, &env)),
        Environment::Home => None,
    };
    let new_title = project.map_or_else(|| "New chat".into(), |name| format!("New chat in {name}"));
    let file = matches!(store.active_target(),Some(Target::Namespace(k)) if d.pages.with(|m|m.get(&k).is_some_and(namespace::Page::can_reference)));
    let list = column()
        .gap(px(0.))
        .w(px(252.))
        .p(px(4.))
        .bg(ink::card)
        .border_1()
        .border_color(ink::line_strong)
        .shadow(floating());
    let list = list.rounded(px(R_MD)).left(move || {
        px(if name == "Ask" {
            monitor_left().0
        } else {
            ((store.window_width.get() - 252.) / 2.).max(0.)
        })
    });
    let list = match name {
        "Ask" => namespace::reference::destinations(store, list),
        "Window" => list
            .child(item("Previous window", chrome.alt_key("["), |s| s.step(-1)))
            .child(item("Next window", chrome.alt_key("]"), |s| s.step(1)))
            .child(item("Fit windows", String::new(), |s| {
                s.desktop.board.update(|b| b.retile())
            }))
            .child(item("Hide window", String::new(), |s| {
                if let Some(id) = s.desktop.board.with_untracked(|b| b.active) {
                    s.dismiss(id, false)
                }
            }))
            .child(item("Show or restore desktop", chrome.mod_key("0"), |s| {
                s.toggle_desktop()
            }))
            .child(item("Agents Monitor", String::new(), |s| {
                s.open_agents_monitor()
            })),
        _ => {
            let mut list = list.child(item(&new_title, chrome.mod_key("N"), |s| s.new_view()));
            if bound {
                list = list.child(item(
                    "Chat without project",
                    chrome.shift_mod_key("N"),
                    |s| s.new_unbound_view(),
                ));
            }
            if file {
                list = list.child(item(
                    "Ask about file or selection",
                    chrome.mod_return().into(),
                    |s| s.ask_alan(),
                ));
            }
            list.child(item("Open project…", chrome.mod_key("O"), |s| {
                s.pick_project()
            }))
            .child(divider_h())
            .child(item("Quick Open", chrome.mod_key("K"), |s| s.quick("")))
            .child(item("Agents Monitor", String::new(), |s| {
                s.open_agents_monitor()
            }))
            .child(item("Namespace", chrome.shift_mod_key("B"), |s| {
                s.browse_active("/")
            }))
            .child(item("Session history", String::new(), |s| {
                s.browse_active(namespace::HISTORY)
            }))
            .child(
                row()
                    .gap(px(12.))
                    .px(px(11.))
                    .h(px(30.))
                    .rounded(px(R_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(ink::accent_wash()))
                    .on_press(move || {
                        d.menu.set(Some("Window"));
                        d.reveal.update(|n| *n += 1);
                    })
                    .child(body("Window").flex_1().min_w(px(0.)).truncate())
                    .child(symbol_sized(
                        include_str!("../../assets/iconmcp/chevron-right.path"),
                        13.,
                        ink::muted,
                    )),
            )
            .child(divider_h())
            .child(item("Cycle appearance", chrome.shift_mod_key("L"), |s| {
                s.cycle_theme()
            }))
            .child(item("Welcome to Alan", String::new(), |s| {
                s.open_tile(Target::Welcome, false)
            }))
            .child(item("Check for Updates", String::new(), |s| {
                s.open_update_popover();
                s.start_update_check(false);
            }))
            .child(item("Workstation…", String::new(), |s| {
                s.open_settings_tab(crate::state::SettingsTab::Workstation);
            }))
            .child(item("Companion…", String::new(), |s| {
                s.open_settings_tab(crate::state::SettingsTab::Companion);
            }))
            .child(item("Settings…", chrome.mod_key(","), |s| {
                s.open_settings()
            }))
        }
    };
    view()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .w_full()
        .h_full()
        .child(
            view()
                .absolute()
                .w_full()
                .h_full()
                .on_press(move || d.menu.set(None)),
        )
        .child(list.absolute())
}

pub(super) fn selection(store: Store) -> View {
    let file = move || match store.active_target() {
        Some(Target::Namespace(key)) => store.desktop.pages.with(|m| {
            m.get(&key)
                .filter(|p| p.can_reference())
                .map(namespace::Page::selected_lines)
        }),
        _ => None,
    };
    view().child(when(
        move || file().is_some(),
        move || {
            on_key("mod+enter", move |_| store.ask_alan());
            row().child(when(
                move || file().flatten().is_some(),
                move || {
                    row()
                        .gap(px(1.))
                        .child(view().w(px(1.)).h(px(16.)).bg(hexa(0xffffff55)))
                        .child(
                            row()
                                .h(px(30.))
                                .px(px(7.))
                                .gap(px(8.))
                                .cursor_pointer()
                                .hover(move |s| s.bg(store.desktop.frame_hover()))
                                .tooltip(hint(PlatformChrome::current().hint_with_shortcut(
                                    "Add reference to the original draft",
                                    PlatformChrome::current().mod_return(),
                                )))
                                .on_press(move || store.ask_alan())
                                .child(
                                    styled("Ask Alan", ts::BODY, 18., move || {
                                        store.desktop.on_frame()
                                    })
                                    .font_weight(FontWeight::MEDIUM),
                                )
                                .child(
                                    styled(
                                        move || file().flatten().unwrap_or_default(),
                                        ts::SMALL,
                                        18.,
                                        move || store.desktop.on_frame(),
                                    )
                                    .tabular_nums(),
                                ),
                        )
                        .child(
                            row()
                                .h(px(30.))
                                .px(px(5.))
                                .cursor_pointer()
                                .hover(move |s| s.bg(store.desktop.frame_hover()))
                                .on_press(move || {
                                    store
                                        .desktop
                                        .menu
                                        .update(|m| *m = (*m != Some("Ask")).then_some("Ask"))
                                })
                                .child(symbol(
                                    include_str!("../../assets/iconmcp/chevron-down.path"),
                                    move || store.desktop.on_frame(),
                                )),
                        )
                },
            ))
        },
    ))
}

fn monitor_label(s: super::agents_monitor::MonitorSummary) -> String {
    let needs = if s.needs_you == 1 {
        "needs you"
    } else {
        "need you"
    };
    match (s.needs_you, s.running) {
        (0, 0) if s.total == 0 => "Agents".into(),
        (0, 0) if s.held_or_paused > 0 => format!("{} paused", s.held_or_paused),
        (0, 0) => format!("{} live", s.total),
        (0, r) => format!("{r} running"),
        (n, 0) => format!("{n} {needs}"),
        (n, r) => format!("{n} {needs}  ·  {r} running"),
    }
}

pub(super) fn agents_monitor_capsule(store: Store) -> View {
    let summary = computed(move || {
        store
            .instances
            .with(|list| super::agents_monitor::summarize(list))
    });
    let d = store.desktop;
    row()
        .cursor_pointer()
        .h(px(28.))
        .px(px(7.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(move || {
            if d.agents_monitor.get() {
                d.frame_hover()
            } else {
                ink::clear()
            }
        })
        .hover(move |s| s.bg(d.frame_hover()))
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(move || summary.get().tooltip_text())
        .tooltip(hint(move || summary.get().tooltip_text()))
        .on_press(move || store.toggle_agents_monitor())
        .child(symbol(
            include_str!("../../assets/iconmcp/activity.path"),
            move || {
                if summary.get().needs_you > 0 {
                    if d.look().klein {
                        hex(0xffdb91)
                    } else {
                        ink::wait()
                    }
                } else if d.look().klein {
                    d.on_frame()
                } else {
                    ink::accent()
                }
            },
        ))
        .child(
            styled(
                move || monitor_label(summary.get()),
                ts::BODY,
                19.,
                move || d.on_frame(),
            )
            .tabular_nums(),
        )
        .child(symbol(
            include_str!("../../assets/iconmcp/chevron-down.path"),
            move || d.on_frame(),
        ))
}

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

fn update_popover(store: Store) -> View {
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
                .tooltip(super::hint(move || store.update_pill_tooltip()))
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

pub(crate) fn monitor_left() -> Points {
    let left = nsh_core::element::desktop::title_bar().left.0;
    px(PlatformChrome::current().bar_leading_padding(left))
}

fn bar_right() -> Points {
    let right = nsh_core::element::desktop::title_bar().right.0;
    px(PlatformChrome::current().bar_trailing_padding(right))
}

pub(crate) fn bar(store: Store) -> View {
    let d = store.desktop;
    let chrome = PlatformChrome::current();

    let now = || chrono::Local::now().format("%H:%M").to_string();
    let clock = signal(now());
    drop(spawn(async move {
        loop {
            let seconds = chrono::Local::now().timestamp().rem_euclid(60);
            nsh_core::element::timer(std::time::Duration::from_secs((60 - seconds) as u64)).await;
            clock.set(now());
        }
    }));
    row()
        .relative()
        .h(px(chrome.bar_height))
        .flex_shrink_0()
        .pl(monitor_left)
        .pr(bar_right)
        .gap(px(8.))
        .bg(move || d.frame())
        .child(agents_monitor_capsule(store))
        .child(selection(store))
        .child(view().flex_1().h_full().window_drag(true))
        .child(crate::browser::viewport::render_top_bar_pills(store))
        .child(crate::settings::workstation::render_top_bar_pill(store))
        .child(crate::settings::companion::render_top_bar_pill(store))
        .child(update_pill(store))
        .child(
            row()
                .w(px(29.))
                .h(px(28.))
                .justify_center()
                .rounded(px(7.))
                .cursor_pointer()
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label("Settings")
                .tooltip(hint(
                    chrome.hint_with_shortcut("Settings", &chrome.mod_key(",")),
                ))
                .hover(move |s| s.bg(d.frame_hover()))
                .on_press(move || store.open_settings())
                .child(symbol(
                    include_str!("../../assets/iconmcp/settings.path"),
                    move || d.on_frame(),
                )),
        )
        .child(when(
            move || store.window_width.get() > 620.,
            move || {
                text(move || clock.get())
                    .text_size(px(ts::BODY))
                    .tabular_nums()
                    .text_color(move || d.on_frame())
            },
        ))
        .child(
            row()
                .absolute()
                .left(move || px((store.window_width.get() - 57.) / 2.))
                .top(px(5.))
                .h(px(30.))
                .w(px(57.))
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label("Alan menu")
                .justify_center()
                .rounded(px(7.))
                .cursor_pointer()
                .hover(move |s| s.bg(d.frame_hover()))
                .on_press(move || {
                    d.menu
                        .update(|m| *m = (*m != Some("Alan")).then_some("Alan"))
                })
                .child(
                    canvas(move || {
                        Painter::new()
                            .fill_color(d.on_frame())
                            .fill_svg(include_str!("alan.path"))
                    })
                    .w(px(43.))
                    .h(px(22.)),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::{
        super::agents_monitor::MonitorSummary, UpdateIndicatorKind, monitor_label,
        progress_ring_arc_svg, update_indicator_kind,
    };
    use crate::update::{ReleaseChannel, UpdateNotice, UpdateState};

    #[test]
    fn monitor_keeps_running_count_while_a_decision_is_pending() {
        let mut s = MonitorSummary {
            total: 3,
            needs_you: 1,
            external: 1,
            running: 2,
            ..Default::default()
        };
        assert_eq!(monitor_label(s), "1 needs you  ·  2 running");
        s.needs_you = 0;
        assert_eq!(monitor_label(s), "2 running");
        assert_eq!(monitor_label(MonitorSummary::default()), "Agents");
    }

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
        assert_eq!(
            super::progress_ring_svg(None),
            super::INDETERMINATE_RING_SVG
        );
        assert_ne!(super::progress_ring_svg(None), progress_ring_arc_svg(0.35));
        // 25% sweeps clockwise from 12 o'clock (8,2) to 3 o'clock (14,8) with large_arc=0.
        assert_eq!(progress_ring_arc_svg(0.25), "M8 2 A6 6 0 0 1 14.000 8.000");
        assert_eq!(progress_ring_arc_svg(0.75), "M8 2 A6 6 0 1 1 2.000 8.000");
        assert_eq!(
            progress_ring_arc_svg(1.0),
            "M8 2 A6 6 0 1 0 8 14 A6 6 0 1 0 8 2"
        );
    }
}
