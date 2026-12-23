use super::*;
use crate::prefs::Look;
use crate::state::ThemeMode;
use nsh_ui_sdk::{AgentViewExt, SelectParts};

fn options<T: Copy + PartialEq + 'static>(
    store: Store,
    label: &'static str,
    values: &[(&'static str, T)],
    field: fn(&mut Look) -> &mut T,
) -> View {
    let mut group = segmented_bar();
    for &(name, value) in values {
        let selected = move || *field(&mut store.desktop.look()) == value;
        group = group.child(
            segment(name, selected, move || {
                store.change_look(|look| *field(look) = value)
            })
            .accessible(true)
            .role(AccessibilityRole::Option)
            .label(format!("{label}, {name}"))
            .accessibility_state(move || AccessibilityState {
                selected: selected(),
                ..Default::default()
            }),
        );
    }
    row()
        .flex_wrap()
        .justify_between()
        .gap(px(5.))
        .py(px(6.))
        .child(body(label))
        .child(group)
}

pub(super) fn appearance(store: Store) -> View {
    let parts = use_part::<SelectParts>(ids::SETTINGS_THEME);
    let mut previews = row()
        .gap(move || {
            px(if store.desktop.settings_width() < 500. {
                2.
            } else {
                6.
            })
        })
        .py(px(9.));
    for (name, mode, wire, color) in [
        ("System", ThemeMode::System, Some("system"), 0xbac0ce),
        ("White", ThemeMode::Light, Some("light"), 0xe3e5eb),
        ("Klein", ThemeMode::Light, None, 0x002fa7),
        ("Black", ThemeMode::Dark, Some("dark"), 0x17191e),
    ] {
        let selected =
            move || store.theme.get() == mode && store.desktop.look().klein == wire.is_none();
        let panel = |dark| {
            view()
                .flex_1()
                .h_full()
                .rounded(px(2.))
                .bg(hex(if dark { 0x373a42 } else { 0xffffff }))
        };
        let option = column()
            .flex_1()
            .min_w(px(0.))
            .gap(px(5.))
            .items_center()
            .cursor_pointer()
            .child(
                view()
                    .p(px(2.))
                    .w_full()
                    .rounded(px(9.))
                    .border_2()
                    .border_color(move || {
                        if selected() {
                            ink::accent()
                        } else {
                            ink::clear()
                        }
                    })
                    .child(
                        column()
                            .h(move || px((store.desktop.settings_width() * 0.092).clamp(42., 78.)))
                            .rounded(px(5.))
                            .bg(hex(color))
                            .px(px(4.))
                            .py(px(4.))
                            .gap(px(3.))
                            .child(
                                view()
                                    .w(px(9.))
                                    .h(px(2.))
                                    .rounded(px(1.))
                                    .bg(hex(if name == "White" { 0x8992a5 } else { 0xffffff })),
                            )
                            .child(
                                row()
                                    .flex_1()
                                    .gap(px(2.))
                                    .child(panel(name == "Black"))
                                    .child(panel(name == "Black" || name == "System")),
                            )
                            .child(
                                view()
                                    .w(relative(0.48))
                                    .h(px(3.))
                                    .rounded(px(1.))
                                    .bg(hex(0x9cb5f8)),
                            ),
                    ),
            )
            .child(small(name).text_color(move || {
                if selected() {
                    ink::accent()
                } else {
                    ink::text()
                }
            }));
        let option = match (wire, &parts) {
            (Some(value), Some(p)) => p.bind_option(option, value, name),
            (Some(_), None) => option.on_press(move || store.set_theme(mode)),
            (None, _) => option
                .accessible(true)
                .role(AccessibilityRole::Option)
                .label("Klein")
                .on_press(move || store.set_klein()),
        };
        // White and Klein both use the SDK's light color scheme. Expose only
        // the selected frame to assistive technology.
        previews = previews.child(option.accessibility_state(move || AccessibilityState {
            selected: selected(),
            ..Default::default()
        }));
    }
    if let Some(p) = parts {
        previews = p.bind_group(previews);
    }
    column()
        .gap(px(0.))
        .child(section_head("Look & Feel", None))
        .child(previews.agent_presence_target(ids::SETTINGS_THEME))
        .child(options(
            store,
            "Window gap (pt)",
            &[
                ("Auto", None),
                ("4", Some(4)),
                ("6", Some(6)),
                ("8", Some(8)),
            ],
            |l| &mut l.gap,
        ))
        .child(options(
            store,
            "Density",
            &[("Comfortable", false), ("Compact", true)],
            |l| &mut l.compact,
        ))
        .child(options(
            store,
            "Title bar controls",
            &[("On focus", false), ("Always", true)],
            |l| &mut l.always_show_controls,
        ))
}
