//! Alan.app: a file-tree-native HITE companion for running `alan` instances.
//!
//! The terminal stays primary. This App lists instances the user started,
//! attaches only on explicit choice, and projects owner files over aP:
//! Needs You decisions, the Root transcript, plan, receipts and X-Ray
//! evidence. Its only writes are the Client-view owner contracts.
//!
//! Material: warm archival paper with subtle grain, crisp hairlines, layered
//! Macintosh shadows and bevelled controls, with alanworks Klein blue as the
//! single accent.

mod avatar;
mod canvas;
mod changes_view;
pub mod cli_bridge;
pub mod client;
mod components;
mod desk;
pub mod discovery;
mod hardware;
pub mod host_runner;
mod inspector;
pub mod model;
mod palette;
pub mod rail;
mod settings;
pub mod state;
mod store_cli;
pub mod tactile;
mod tape_view;
pub mod worker;

use components::{
    BtnSize, MONO, Tone, body, button, button_sized, caption, card, column, divider_h, divider_v,
    hairline, ink, kbd, modal_chassis, mono, oled, path, row, section, segment, segmented_bar,
    small, status_led, sunken,
};
use host_runner::{LaunchMode, Posture};
use model::{Activity, RequestKind, is_reject, option_label};
use nsh_core::desktop::{MenuRole, TitleBarOptions, TitleBarStyle, WindowAttributes};
use nsh_core::element::desktop::{
    MenuItem, cancel_quit_request, on_quit_request, set_application_menu, title_bar, window,
};
use nsh_core::element::input;
use nsh_core::prelude::*;
use state::{DrawerTab, RackLayout, StageTab, Store, StyleEdition, ThemeMode, preview};

/// Bundle identifier shared by the desktop launchers.
pub const APP_ID: &str = "systems.thinksmart.alan";

const BAR: f32 = 42.0;

static LAUNCH_ATTACH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
static LAUNCH_OPEN: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
static LAUNCH_STAGE: std::sync::OnceLock<state::StageTab> = std::sync::OnceLock::new();
static LAUNCH_DRAWER: std::sync::OnceLock<state::DrawerTab> = std::sync::OnceLock::new();
static LAUNCH_DRAWER_CLOSED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
static LAUNCH_SETTINGS: std::sync::OnceLock<state::SettingsTab> = std::sync::OnceLock::new();
static LAUNCH_THEME: std::sync::OnceLock<state::ThemeMode> = std::sync::OnceLock::new();
static LAUNCH_STYLE: std::sync::OnceLock<state::StyleEdition> = std::sync::OnceLock::new();
static LAUNCH_RACK: std::sync::OnceLock<state::RackLayout> = std::sync::OnceLock::new();
static LAUNCH_RACK_BAY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Explicit launch-time Project Rack orientation (`--rack top|side`).
pub fn rack_on_launch(rack: &str) {
    let _ = LAUNCH_RACK.set(state::parse_rack_layout(rack));
}

/// Explicit launch-time Project Bay visibility (`--rack-bay open|closed`).
pub fn rack_bay_on_launch(bay: &str) {
    let open = matches!(
        bay.trim().to_ascii_lowercase().as_str(),
        "open" | "true" | "1"
    );
    let _ = LAUNCH_RACK_BAY.set(open);
}

/// Explicit launch-time theme (`--theme light|dark`).
pub fn theme_on_launch(theme: &str) {
    let parsed = match theme.trim().to_ascii_lowercase().as_str() {
        "dark" | "black" => state::ThemeMode::Dark,
        _ => state::ThemeMode::Light,
    };
    let _ = LAUNCH_THEME.set(parsed);
}

/// Explicit launch-time design style (`--style field|swiss`).
pub fn style_on_launch(style: &str) {
    let _ = LAUNCH_STYLE.set(components::parse_style_edition(style));
}

/// Explicit launch-time Settings Hub tab (`--settings mcp|routing|skills|memory|general`).
pub fn settings_on_launch(tab: &str) {
    let parsed = match tab.trim().to_ascii_lowercase().as_str() {
        "routing" => state::SettingsTab::Routing,
        "skills" => state::SettingsTab::Skills,
        "memory" => state::SettingsTab::Memory,
        "general" => state::SettingsTab::General,
        _ => state::SettingsTab::Mcp,
    };
    let _ = LAUNCH_SETTINGS.set(parsed);
}

/// Explicit launch-time selection (`alan-gui --attach <runtime-dir>`), the GUI
/// counterpart of `alan attach --runtime-dir`. Never inferred.
pub fn attach_on_launch(runtime_dir: std::path::PathBuf) {
    let _ = LAUNCH_ATTACH.set(runtime_dir);
}

/// Explicit launch-time project open (`alan-gui --open <project-dir>`).
pub fn open_on_launch(project_dir: std::path::PathBuf) {
    let _ = LAUNCH_OPEN.set(project_dir);
}

/// Explicit launch-time stage view (`--stage conversation|tape|changes`).
pub fn stage_on_launch(stage: &str) {
    let parsed = match stage.trim().to_ascii_lowercase().as_str() {
        "tape" => state::StageTab::Tape,
        "changes" | "diff" => state::StageTab::Changes,
        _ => state::StageTab::Conversation,
    };
    let _ = LAUNCH_STAGE.set(parsed);
}

/// Explicit launch-time panel tab (`--drawer mnt|fs|closed`).
pub fn drawer_on_launch(drawer: &str) {
    let parsed = match drawer.trim().to_ascii_lowercase().as_str() {
        "mnt" | "context" => Some(state::DrawerTab::Mnt),
        "fs" | "files" => Some(state::DrawerTab::Fs),
        _ => None,
    };
    let _ = LAUNCH_DRAWER.set(parsed.unwrap_or(state::DrawerTab::Mnt));
    let _ = LAUNCH_DRAWER_CLOSED.set(parsed.is_none());
}

#[native_module("alan/native")]
fn native(registry: &mut Registry) {
    registry.assets(assets!());
    registry.register::<App>();
}

fn window_attributes() -> WindowAttributes {
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(px(BAR));
    bar.controls_offset = Some(point(px(14.0), px(12.0)));
    let mut attrs = WindowAttributes::default();
    attrs.title_bar = Some(bar);
    attrs.min_size = Some(Some(size(px(1080.0), px(700.0))));
    attrs
}

/// Mounts the workbench: Macintosh title bar, sidebar, paper stage, drawer, footer.
#[component]
pub fn App() -> impl IntoElement {
    register_fonts();
    let store = Store::new();
    let initial_theme = LAUNCH_THEME
        .get()
        .copied()
        .or_else(|| {
            std::env::var("ALAN_GUI_THEME").ok().map(|t| {
                match t.trim().to_ascii_lowercase().as_str() {
                    "dark" | "black" => ThemeMode::Dark,
                    _ => ThemeMode::Light,
                }
            })
        })
        .unwrap_or_default();
    let initial_style = LAUNCH_STYLE
        .get()
        .copied()
        .or_else(|| {
            std::env::var("ALAN_GUI_STYLE")
                .ok()
                .map(|s| components::parse_style_edition(&s))
        })
        .unwrap_or_default();
    store.theme.set(initial_theme);
    store.style.set(initial_style);
    let initial_rack = LAUNCH_RACK
        .get()
        .copied()
        .or_else(|| {
            std::env::var("ALAN_GUI_RACK")
                .ok()
                .map(|r| state::parse_rack_layout(&r))
        })
        .unwrap_or_default();
    store.rack_layout.set(initial_rack);
    if let Some(open) = LAUNCH_RACK_BAY.get().copied().or_else(|| {
        std::env::var("ALAN_GUI_RACK_BAY").ok().map(|b| {
            matches!(
                b.trim().to_ascii_lowercase().as_str(),
                "open" | "true" | "1"
            )
        })
    }) {
        store.rack_bay_open.set(open);
    }
    components::set_theme_mode(initial_theme);
    components::set_style_edition(initial_style);
    set_tokens(
        nsh_base::tokens_of(Some(&components::theme_json(initial_theme, initial_style)))
            .expect("valid theme"),
    );
    store.start();
    if let Some(dir) = LAUNCH_ATTACH.get() {
        match discovery::inspect(dir, discovery::current_uid(), |_| true) {
            Ok(candidate) => store.attach(candidate),
            Err(err) => store.toast.set(Some((
                format!("{} is not attachable ({err:?})", dir.display()),
                false,
            ))),
        }
    }
    if let Some(dir) = LAUNCH_OPEN.get() {
        store.open_project(dir.clone(), LaunchMode::Fresh, Posture::Governed);
    }
    if let Some(stage) = LAUNCH_STAGE.get().copied().or_else(|| {
        std::env::var("ALAN_GUI_STAGE")
            .ok()
            .map(|s| match s.trim().to_ascii_lowercase().as_str() {
                "tape" => state::StageTab::Tape,
                "changes" | "diff" => state::StageTab::Changes,
                _ => state::StageTab::Conversation,
            })
    }) {
        store.stage_tab.set(stage);
    }
    if let Ok(drawer_env) = std::env::var("ALAN_GUI_DRAWER") {
        match drawer_env.trim().to_ascii_lowercase().as_str() {
            "mnt" | "context" => {
                store.drawer_tab.set(state::DrawerTab::Mnt);
                store.drawer_open.set(true);
            }
            "fs" | "files" => {
                store.drawer_tab.set(state::DrawerTab::Fs);
                store.drawer_open.set(true);
            }
            _ => store.drawer_open.set(false),
        }
    }
    if let Some(drawer) = LAUNCH_DRAWER.get().copied() {
        store.drawer_tab.set(drawer);
        store
            .drawer_open
            .set(!LAUNCH_DRAWER_CLOSED.get().copied().unwrap_or(true));
    }
    if let Some(tab) = LAUNCH_SETTINGS.get().copied().or_else(|| {
        std::env::var("ALAN_GUI_SETTINGS").ok().map(|t| {
            match t.trim().to_ascii_lowercase().as_str() {
                "routing" => state::SettingsTab::Routing,
                "skills" => state::SettingsTab::Skills,
                "memory" => state::SettingsTab::Memory,
                "general" => state::SettingsTab::General,
                _ => state::SettingsTab::Mcp,
            }
        })
    }) {
        store.open_settings_tab(tab);
    }
    let last_fs_focus = signal::<Option<String>>(None);
    effect(move || {
        let cur_focus = store.focus.get();
        let focus_changed = last_fs_focus.with_untracked(|prev| *prev != cur_focus);
        if focus_changed {
            last_fs_focus.set(cur_focus.clone());
            store.fs_entries.set(Vec::new());
            store.fs_preview.set(None);
            store.fs_path.set("/".into());
        }
        if store.drawer_tab.get() == state::DrawerTab::Fs
            && store.drawer_open.get()
            && cur_focus.is_some()
            && (focus_changed || store.fs_entries.with_untracked(Vec::is_empty))
        {
            let p = store.fs_path.get_untracked();
            store.browse_fs(p);
        }
    });
    setup_menu(store);
    on_quit_request(move || store.request_quit());
    shortcuts(store);
    // Receipts fade; they are acknowledgements, not history.
    effect(move || {
        if store.toast.get().is_some() {
            drop(set_timeout(std::time::Duration::from_secs(4), move || {
                store.toast.set(None)
            }));
        }
    });

    window()
        .id("main")
        .title("Alan")
        .attributes(window_attributes())
        .default_size(size(px(1280.0), px(820.0)))
        .restore_bounds(true)
        .content(move || {
            view().flex().flex_col().flex_1().child(each(
                move || vec![(store.theme.get(), store.style.get())],
                |k: &(ThemeMode, StyleEdition)| *k,
                move |item, _| {
                    let (m, st) = item.get();
                    components::set_theme_mode(m);
                    components::set_style_edition(st);
                    set_tokens(
                        nsh_base::tokens_of(Some(&components::theme_json(m, st)))
                            .expect("valid theme"),
                    );
                    workbench_root(store)
                },
            ))
        })
}

fn workbench_root(store: Store) -> View {
    let stage_and_inspector = move || {
        view()
            .relative()
            .flex()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(
                view()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(desk::layer())
                    .child(canvas::render(store)),
            )
            .child(when(
                move || store.drawer_open.get(),
                move || {
                    view()
                        .flex()
                        .flex_row()
                        .h_full()
                        .child(divider_v())
                        .child(inspector::render(store))
                },
            ))
            .child(when(
                move || {
                    store.rack_layout.get() == RackLayout::Side
                        && store.rack_bay_open.get()
                        && store.window_width.get() < 1100.0
                },
                move || {
                    view()
                        .absolute()
                        .top(px(0.0))
                        .left(px(0.0))
                        .w_full()
                        .h_full()
                        .flex()
                        .flex_row()
                        .child(when(
                            move || !store.rack_bay_pinned.get(),
                            move || {
                                view()
                                    .absolute()
                                    .top(px(0.0))
                                    .left(px(0.0))
                                    .w_full()
                                    .h_full()
                                    .bg(ink::backdrop())
                                    .on_press(move || store.close_rack_bay())
                            },
                        ))
                        .child(
                            view()
                                .relative()
                                .h_full()
                                .flex()
                                .flex_row()
                                .shadow(modal_chassis())
                                .child(rail::render_side_bay(store))
                                .child(divider_v()),
                        )
                },
            ))
    };

    view()
        .flex()
        .flex_col()
        .flex_1()
        .bg(ink::window())
        .text_color(ink::text())
        .on_layout(move |b: &Bounds<Points>| {
            let w = b.size.width.0;
            if w > 0.0 {
                let prev = store.window_width.get_untracked();
                if (prev - w).abs() > 1.0 {
                    store.window_width.set(w);
                    if prev >= 1100.0
                        && w < 1100.0
                        && store.rack_layout.get_untracked() == RackLayout::Side
                        && store.rack_bay_open.get_untracked()
                        && !store.rack_bay_pinned.get_untracked()
                    {
                        store.close_rack_bay();
                    }
                }
            }
        })
        .child(topbar(store))
        .child(divider_h())
        .child(when(
            move || !store.settings_open.get() && store.rack_layout.get() == RackLayout::Top,
            move || {
                column()
                    .gap(px(0.0))
                    .child(rail::render_top_rack(store))
                    .child(divider_h())
                    .child(when(
                        move || store.rack_bay_open.get(),
                        move || {
                            column()
                                .gap(px(0.0))
                                .child(rail::render_top_bay(store))
                                .child(divider_h())
                        },
                    ))
            },
        ))
        .child(yield_bar(store))
        .child(
            view()
                .flex()
                .flex_row()
                .flex_1()
                .min_h(px(0.0))
                .child(when(
                    move || !store.settings_open.get(),
                    move || {
                        view()
                            .flex()
                            .flex_row()
                            .flex_1()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .child(when(
                                move || store.rack_layout.get() == RackLayout::Side,
                                move || {
                                    view()
                                        .flex()
                                        .flex_row()
                                        .h_full()
                                        .child(rail::render_side_rack(store))
                                        .child(divider_v())
                                        .child(when(
                                            move || {
                                                store.rack_bay_open.get()
                                                    && store.window_width.get() >= 1100.0
                                            },
                                            move || {
                                                view()
                                                    .flex()
                                                    .flex_row()
                                                    .h_full()
                                                    .child(rail::render_side_bay(store))
                                                    .child(divider_v())
                                            },
                                        ))
                                },
                            ))
                            .child(stage_and_inspector())
                    },
                ))
                .child(when(
                    move || store.settings_open.get(),
                    move || {
                        view()
                            .flex()
                            .flex_row()
                            .flex_1()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .child(settings::render_rail(store))
                            .child(divider_v())
                            .child(
                                view()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .min_h(px(0.0))
                                    .child(desk::layer())
                                    .child(settings::render_page(store)),
                            )
                    },
                ))
                .child(when(
                    move || store.palette_open.get(),
                    move || {
                        view()
                            .absolute()
                            .top(px(0.0))
                            .left(px(0.0))
                            .w_full()
                            .h_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .pt(px(64.0))
                            .child(
                                view()
                                    .absolute()
                                    .top(px(0.0))
                                    .left(px(0.0))
                                    .w_full()
                                    .h_full()
                                    .bg(ink::backdrop())
                                    .on_press(move || store.palette_open.set(false)),
                            )
                            .child(palette::render(store))
                    },
                ))
                .child(when(
                    move || store.mount_picker_open.get(),
                    move || {
                        view()
                            .absolute()
                            .top(px(0.0))
                            .left(px(0.0))
                            .w_full()
                            .h_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .pt(px(64.0))
                            .child(
                                view()
                                    .absolute()
                                    .top(px(0.0))
                                    .left(px(0.0))
                                    .w_full()
                                    .h_full()
                                    .bg(ink::backdrop())
                                    .on_press(move || store.close_mount_picker()),
                            )
                            .child(palette::render_mount_picker(store))
                    },
                ))
                .child(when(
                    move || store.open_prompt.get().is_some(),
                    move || open_prompt_modal(store),
                ))
                .child(when(
                    move || store.confirm_quit.get(),
                    move || confirm_quit_modal(store),
                )),
        )
}

/// The alanworks faces: Go and Go Mono (BSD) for text, League Gothic (OFL)
/// for display. Registered from the binary so the look never depends on what
/// the machine has installed.
fn register_fonts() {
    for bytes in [
        include_bytes!("../assets/fonts/Go-Regular.ttf").as_slice(),
        include_bytes!("../assets/fonts/Go-Medium.ttf").as_slice(),
        include_bytes!("../assets/fonts/Go-Mono.ttf").as_slice(),
        include_bytes!("../assets/fonts/Go-Mono-Bold.ttf").as_slice(),
        include_bytes!("../assets/fonts/LeagueGothic.ttf").as_slice(),
    ] {
        drop(register_font(bytes.to_vec()));
    }
}

fn setup_menu(store: Store) {
    set_application_menu(vec![
        MenuItem::submenu(
            "Alan",
            [
                MenuItem::role(MenuRole::About),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Hide),
                MenuItem::role(MenuRole::HideOthers),
                MenuItem::role(MenuRole::ShowAll),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Quit),
            ],
        ),
        MenuItem::submenu(
            "File",
            [
                MenuItem::new("Open Project…")
                    .shortcut("mod+o")
                    .on_select(move || store.pick_project()),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Close),
            ],
        ),
        MenuItem::submenu(
            "Edit",
            [
                MenuItem::role(MenuRole::Undo),
                MenuItem::role(MenuRole::Redo),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Cut),
                MenuItem::role(MenuRole::Copy),
                MenuItem::role(MenuRole::Paste),
                MenuItem::role(MenuRole::SelectAll),
            ],
        ),
        MenuItem::submenu(
            "Window",
            [
                MenuItem::role(MenuRole::Minimize),
                MenuItem::role(MenuRole::Zoom),
                MenuItem::separator(),
                MenuItem::role(MenuRole::ToggleFullScreen),
            ],
        ),
    ]);
}

fn open_prompt_modal(store: Store) -> View {
    let sheet = card()
        .w(px(460.0))
        .rounded(px(14.0))
        .p(px(20.0))
        .gap(px(14.0))
        .border_color(ink::line_strong())
        .shadow(modal_chassis())
        .child(
            column()
                .gap(px(4.0))
                .child(section("Open project in Alan"))
                .child(body(move || {
                    store
                        .open_prompt
                        .get()
                        .map(|(dir, _, _)| host_runner::project_label(&dir))
                        .unwrap_or_default()
                }))
                .child(path(move || {
                    store
                        .open_prompt
                        .get()
                        .map(|(dir, _, _)| dir.display().to_string())
                        .unwrap_or_default()
                })),
        )
        .child(
            column().gap(px(6.0)).child(small("Session")).child(
                row()
                    .gap(px(10.0))
                    .child(
                        segmented_bar()
                            .child(segment(
                                "Standard",
                                move || {
                                    store
                                        .open_prompt
                                        .get()
                                        .is_some_and(|(_, m, _)| m == LaunchMode::Fresh)
                                },
                                move || {
                                    store.open_prompt.update(|opt| {
                                        if let Some((_, m, _)) = opt {
                                            *m = LaunchMode::Fresh;
                                        }
                                    });
                                },
                            ))
                            .child(segment(
                                "Ephemeral",
                                move || {
                                    store
                                        .open_prompt
                                        .get()
                                        .is_some_and(|(_, m, _)| m == LaunchMode::Ephemeral)
                                },
                                move || {
                                    store.open_prompt.update(|opt| {
                                        if let Some((_, m, _)) = opt {
                                            *m = LaunchMode::Ephemeral;
                                        }
                                    });
                                },
                            )),
                    )
                    .child(view().flex_1())
                    .child(caption(move || {
                        store
                            .open_prompt
                            .get()
                            .map(|(_, m, _)| match m {
                                LaunchMode::Fresh => "new project-scoped session",
                                LaunchMode::Ephemeral => "scratch ephemeral session",
                            })
                            .unwrap_or_default()
                    })),
            ),
        )
        .child(
            column().gap(px(6.0)).child(small("Trust posture")).child(
                row()
                    .gap(px(10.0))
                    .child(
                        segmented_bar()
                            .child(segment(
                                "Governed",
                                move || {
                                    store
                                        .open_prompt
                                        .get()
                                        .is_some_and(|(_, _, p)| p == Posture::Governed)
                                },
                                move || {
                                    store.open_prompt.update(|opt| {
                                        if let Some((_, _, p)) = opt {
                                            *p = Posture::Governed;
                                        }
                                    });
                                },
                            ))
                            .child(segment(
                                "Smart",
                                move || {
                                    store
                                        .open_prompt
                                        .get()
                                        .is_some_and(|(_, _, p)| p == Posture::Smart)
                                },
                                move || {
                                    store.open_prompt.update(|opt| {
                                        if let Some((_, _, p)) = opt {
                                            *p = Posture::Smart;
                                        }
                                    });
                                },
                            ))
                            .child(segment(
                                "Trusted",
                                move || {
                                    store
                                        .open_prompt
                                        .get()
                                        .is_some_and(|(_, _, p)| p == Posture::Trusted)
                                },
                                move || {
                                    store.open_prompt.update(|opt| {
                                        if let Some((_, _, p)) = opt {
                                            *p = Posture::Trusted;
                                        }
                                    });
                                },
                            )),
                    )
                    .child(view().flex_1())
                    .child(caption(move || {
                        store
                            .open_prompt
                            .get()
                            .map(|(_, _, p)| p.label().to_string())
                            .unwrap_or_default()
                    })),
            ),
        )
        .child(divider_h())
        .child(
            row()
                .gap(px(8.0))
                .child(view().flex_1())
                .child(button("Cancel", Tone::Quiet, move || {
                    store.open_prompt.set(None)
                }))
                .child(button_sized(
                    "Start Host",
                    Tone::Primary,
                    BtnSize::Md,
                    move || {
                        if let Some((dir, mode, posture)) = store.open_prompt.get_untracked() {
                            store.open_prompt.set(None);
                            store.open_project(dir, mode, posture);
                        }
                    },
                )),
        );
    modal_backdrop(
        store,
        tactile::reveal(sheet, 0.0, -6.0, Some(0.97), tactile::PALETTE_MS, false),
    )
}

fn confirm_quit_modal(store: Store) -> View {
    let sheet = card()
        .w(px(430.0))
        .rounded(px(14.0))
        .p(px(20.0))
        .gap(px(14.0))
        .border_color(ink::line_strong())
        .shadow(modal_chassis())
        .child(section("Active projects running"))
        .child(body(move || {
            let n = store.running_managed_count();
            format!(
                "{n} app-hosted project(s) are currently running. Quitting Alan.app checkpoints and stops managed hosts cleanly; terminal sessions keep running."
            )
        }))
        .child(divider_h())
        .child(
            row()
                .gap(px(8.0))
                .child(view().flex_1())
                .child(button("Keep Running", Tone::Quiet, move || {
                    store.confirm_quit.set(false);
                    cancel_quit_request();
                }))
                .child(button_sized("Stop & Quit", Tone::Danger, BtnSize::Md, move || {
                    store.quit_now()
                })),
        );
    modal_backdrop(
        store,
        tactile::reveal(sheet, 0.0, -6.0, Some(0.97), tactile::PALETTE_MS, false),
    )
}

fn modal_backdrop(store: Store, dialog: View) -> View {
    view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(88.0))
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .w_full()
                .h_full()
                .bg(ink::backdrop())
                .on_press(move || {
                    store.open_prompt.set(None);
                    if store.confirm_quit.get_untracked() {
                        store.confirm_quit.set(false);
                        cancel_quit_request();
                    }
                }),
        )
        .child(dialog)
}

fn shortcuts(store: Store) {
    on_key("mod+k", move |_| {
        store.mount_picker_open.set(false);
        store.palette_open.update(|open| *open = !*open);
    });
    on_key("mod+e", move |_| store.toggle_rack_bay());
    on_key("mod+shift+m", move |_| store.toggle_mount_picker());
    on_key("mod+o", move |_| store.pick_project());
    on_key("mod+,", move |_| {
        if store.settings_open.get_untracked() {
            store.settings_open.set(false);
        } else {
            store.open_settings();
        }
    });
    on_key("mod+\\", move |_| store.toggle_drawer());
    on_key("mod+i", move |_| store.toggle_drawer());
    on_key("mod+t", move |_| {
        store.stage_tab.update(|tab| {
            *tab = if *tab == state::StageTab::Tape {
                state::StageTab::Conversation
            } else {
                state::StageTab::Tape
            };
        });
    });
    on_key("mod+d", move |_| {
        store.stage_tab.update(|tab| {
            *tab = if *tab == state::StageTab::Changes {
                state::StageTab::Conversation
            } else {
                state::StageTab::Changes
            };
        });
    });
    on_key("mod+.", move |_| store.interrupt());
    on_key("mod+j", move |_| store.cycle_and_jump_yield());
    on_key("mod+shift+c", move |_| store.copy_attach());
    on_key("mod+shift+l", move |_| store.toggle_theme());
    on_key("mod+r", move |_| {
        store.scan();
        store.refresh_projects();
    });
    for n in 1..=9usize {
        on_key(format!("mod+{n}").as_str(), move |_| {
            let project_key = store
                .projects
                .with_untracked(|list| list.get(n - 1).map(|p| p.project_key.clone()));
            if let Some(pk) = project_key {
                store.select_project(&pk);
                return;
            }
            let key = store
                .instances
                .with_untracked(|list| list.get(n - 1).map(|i| i.key().to_string()));
            if let Some(k) = key {
                store.select_instance(&k);
            }
        });
    }
    on_key("escape", move |_| {
        if store.confirm_quit.get_untracked() {
            store.confirm_quit.set(false);
            cancel_quit_request();
        } else if store.mount_picker_open.get_untracked() {
            store.close_mount_picker();
        } else if store.open_prompt.get_untracked().is_some() {
            store.open_prompt.set(None);
        } else if store.palette_open.get_untracked() {
            store.palette_open.set(false);
            store.palette_query.set(String::new());
        } else if store.settings_open.get_untracked() {
            store.settings_open.set(false);
        } else if store.yield_inspect_open.get_untracked() {
            store.yield_inspect_open.set(false);
        } else if store.rack_bay_open.get_untracked() && !store.rack_bay_pinned.get_untracked() {
            store.close_rack_bay();
        } else if store.stage_tab.get_untracked() != state::StageTab::Conversation {
            store.stage_tab.set(state::StageTab::Conversation);
        }
    });
}

/// Global `36px` orange `Needs You` Yield Bar directly below the topbar, shown
/// only when cross-project or active blocking Yields exist.
fn yield_bar(store: Store) -> View {
    view().child(when(
        move || !store.settings_open.get() && !store.attention().is_empty(),
        move || {
            let bar = view()
                .h(px(36.0))
                .px(px(12.0))
                .bg(ink::warn_wash())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    view()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded(px(3.0))
                        .bg(ink::wait()),
                )
                .child(
                    text("NEEDS YOU")
                        .font_family(MONO)
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink::wait()),
                )
                .child(when(
                    move || store.attention().len() > 1,
                    move || {
                        row()
                            .gap(px(2.0))
                            .child(button_sized("‹", Tone::Quiet, BtnSize::Xs, move || {
                                store.prev_yield()
                            }))
                            .child(
                                text(move || {
                                    store
                                        .current_yield()
                                        .map(|(idx, len, _)| format!("[{}/{}]", idx + 1, len))
                                        .unwrap_or_default()
                                })
                                .font_family(MONO)
                                .tabular_nums()
                                .text_size(px(10.5))
                                .text_color(ink::text()),
                            )
                            .child(button_sized("›", Tone::Quiet, BtnSize::Xs, move || {
                                store.next_yield()
                            }))
                    },
                ))
                .child(when(
                    move || store.attention().len() == 1,
                    || {
                        text("[1/1]")
                            .font_family(MONO)
                            .tabular_nums()
                            .text_size(px(10.5))
                            .text_color(ink::muted())
                    },
                ))
                .child(
                    text(move || {
                        store
                            .current_yield()
                            .map(|(_, _, att)| {
                                format!(
                                    "{} · {}",
                                    att.instance_label,
                                    preview(&att.request.title, 64)
                                )
                            })
                            .unwrap_or_default()
                    })
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ink::text()),
                )
                .child(view().flex_1())
                .child(when(
                    move || {
                        store
                            .current_yield()
                            .is_some_and(|(_, _, a)| a.request.kind == RequestKind::Confirmation)
                    },
                    move || {
                        row()
                            .gap(px(4.0))
                            .child(button_sized(
                                "Approve",
                                Tone::Primary,
                                BtnSize::Xs,
                                move || {
                                    if let Some((_, _, att)) = store.current_yield() {
                                        let choice = att
                                            .request
                                            .choices()
                                            .into_iter()
                                            .find(|c| !is_reject(c))
                                            .unwrap_or_else(|| "approve".into());
                                        store.respond(&att, &choice);
                                    }
                                },
                            ))
                            .child(button_sized("Deny", Tone::Danger, BtnSize::Xs, move || {
                                if let Some((_, _, att)) = store.current_yield() {
                                    let choice = att
                                        .request
                                        .choices()
                                        .into_iter()
                                        .find(|c| is_reject(c))
                                        .unwrap_or_else(|| "reject".into());
                                    store.respond(&att, &choice);
                                }
                            }))
                    },
                ))
                .child(button_sized(
                    move || {
                        if store.yield_inspect_open.get() {
                            "Hide"
                        } else {
                            "Inspect"
                        }
                    },
                    Tone::Plain,
                    BtnSize::Xs,
                    move || store.yield_inspect_open.update(|v| *v = !*v),
                ))
                .child(button_sized(
                    "Jump ↗",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
                        if let Some((_, _, att)) = store.current_yield() {
                            store.jump_to_yield(&att);
                        }
                    },
                ))
                .child(kbd("⌘J"));

            let inspect_panel = when(
                move || store.yield_inspect_open.get(),
                move || {
                    view().child(each(
                        move || {
                            store
                                .current_yield()
                                .map(|(_, _, att)| vec![att])
                                .unwrap_or_default()
                        },
                        |att: &state::Attention| att.identity(),
                        move |item, _| {
                            let att = item.get();
                            let att_for_choices = att.clone();
                            let att_for_quick = att.clone();
                            let att_for_submit = att.clone();
                            let att_for_enter = att.clone();
                            let is_conf = att.request.kind == RequestKind::Confirmation;
                            let answerable = att.request.answerable_here();
                            let choices = att.request.choices();
                            let quick_answers = att.request.quick_answers();
                            let mut box_col = column()
                                .px(px(14.0))
                                .py(px(10.0))
                                .gap(px(8.0))
                                .bg(ink::card())
                                .child(
                                    row()
                                        .gap(px(8.0))
                                        .child(
                                            body(att.request.title.clone())
                                                .font_weight(FontWeight::SEMIBOLD),
                                        )
                                        .child(view().flex_1())
                                        .child(path(format!(
                                            "{} · {}",
                                            att.instance_label, att.agent
                                        ))),
                                );
                            if let Some(detail) = att.request.detail.clone() {
                                box_col = box_col.child(small(detail));
                            }
                            if let Some(reason) = att.request.reason.clone() {
                                box_col = box_col.child(caption(format!("Policy: {reason}")));
                            }
                            if let Some(cap) = att.request.capability.clone() {
                                box_col = box_col.child(mono(format!("Capability: {cap}")));
                            }
                            if is_conf {
                                let mut opts = row().gap(px(6.0));
                                for c in choices {
                                    let att_btn = att_for_choices.clone();
                                    let wire = c.clone();
                                    let tone = if is_reject(&c) {
                                        Tone::Danger
                                    } else {
                                        Tone::Plain
                                    };
                                    opts = opts.child(button_sized(
                                        option_label(&c),
                                        tone,
                                        BtnSize::Xs,
                                        move || store.respond(&att_btn, &wire),
                                    ));
                                }
                                box_col = box_col.child(opts);
                            } else if answerable {
                                if !quick_answers.is_empty() {
                                    let mut qrow = row().gap(px(6.0));
                                    for (wire, label) in quick_answers {
                                        let att_q = att_for_quick.clone();
                                        qrow = qrow.child(button_sized(
                                            label,
                                            Tone::Plain,
                                            BtnSize::Xs,
                                            move || store.respond(&att_q, &wire),
                                        ));
                                    }
                                    box_col = box_col.child(qrow);
                                }
                                box_col = box_col.child(
                                    row()
                                        .gap(px(8.0))
                                        .child(
                                            view()
                                                .flex_1()
                                                .px(px(8.0))
                                                .py(px(4.0))
                                                .rounded(px(4.0))
                                                .border_1()
                                                .border_color(ink::line())
                                                .bg(ink::well())
                                                .shadow(sunken())
                                                .child(
                                                    input()
                                                        .placeholder("Type answer and press Enter…")
                                                        .value(move || store.answer_draft.get())
                                                        .on_change(move |v: &str| {
                                                            store.answer_draft.set(v.to_string())
                                                        })
                                                        .on_submit(move |_: &str| {
                                                            let ans =
                                                                store.answer_draft.get_untracked();
                                                            if !ans.trim().is_empty() {
                                                                store.respond(&att_for_enter, &ans);
                                                            }
                                                        }),
                                                ),
                                        )
                                        .child(button_sized(
                                            "Send Answer",
                                            Tone::Primary,
                                            BtnSize::Xs,
                                            move || {
                                                let ans = store.answer_draft.get_untracked();
                                                if !ans.trim().is_empty() {
                                                    store.respond(&att_for_submit, &ans);
                                                }
                                            },
                                        )),
                                );
                            } else {
                                box_col = box_col.child(
                                    row()
                                        .gap(px(8.0))
                                        .child(small("Multi-question form — continue in Terminal."))
                                        .child(button_sized(
                                            "Terminal ↗",
                                            Tone::Plain,
                                            BtnSize::Xs,
                                            move || store.copy_attach(),
                                        )),
                                );
                            }
                            column().child(hairline()).child(box_col)
                        },
                    ))
                },
            );

            column()
                .gap(px(0.0))
                .child(bar)
                .child(inspect_panel)
                .child(divider_h())
        },
    ))
}

/// Unified 42px Pro-App topbar: traffic lights clearance, Focus breadcrumb,
/// Chat/Tape switcher, right telemetry capsules, and Field/Swiss + Light/Dark toggles.
fn topbar(store: Store) -> View {
    let has_stage_target = move || store.focused().is_some() || store.focused_project().is_some();
    let has_focus = move || store.focused().is_some();
    let is_running = move || {
        store
            .focused()
            .is_some_and(|i| i.snap.activity == Activity::Running)
    };
    let queue_paused = move || {
        store
            .focused()
            .is_some_and(|i| i.snap.queue_paused && i.snap.activity != Activity::Running)
    };
    let in_subagent = move || {
        store
            .focused()
            .is_some_and(|i| !i.snap.root_agent.is_empty() && i.agent_path() != i.snap.root_agent)
    };
    let is_tty = move || store.focused().is_some_and(|i| i.is_tty());
    let mount_count = move || {
        let grants = store.focused().map(|i| i.snap.grants.len()).unwrap_or(0);
        let chips = store.mount_chips.with(Vec::len);
        grants + chips
    };

    let oled_text = move || {
        if store.settings_open.get() {
            return "CFG · SYS".to_string();
        }
        if let Some(i) = store.focused() {
            let tag = match i.state_text().as_str() {
                "working" | "running" => "RUN",
                "needs you" => "REQ",
                "attaching" => "LNK",
                "disconnected" => "ERR",
                _ => "RDY",
            };
            return format!("{tag} · {}", i.agent_path());
        }
        if store.is_starting_selected_project() {
            return "BOOT · …".to_string();
        }
        if let Some(p) = store.focused_project() {
            return format!("IDLE · {} WS", p.streams.len());
        }
        "IDLE · 0".to_string()
    };

    let oled_led = move || {
        if store.settings_open.get() {
            return ink::faint();
        }
        if let Some(i) = store.focused() {
            return status_led(&i.state_text());
        }
        if store.is_starting_selected_project() {
            return ink::wait();
        }
        ink::faint()
    };

    let rack_switch = move || {
        segmented_bar()
            .child(segment(
                "Top",
                move || store.rack_layout.get() == RackLayout::Top,
                move || store.set_rack_layout(RackLayout::Top),
            ))
            .child(segment(
                "Side",
                move || store.rack_layout.get() == RackLayout::Side,
                move || store.set_rack_layout(RackLayout::Side),
            ))
    };

    let settings_btn = move || {
        button_sized("⚙", Tone::Quiet, BtnSize::Xs, move || {
            if store.settings_open.get_untracked() {
                store.settings_open.set(false);
            } else {
                store.open_settings();
            }
        })
        .border_color(move || {
            if store.settings_open.get() {
                ink::line_strong()
            } else {
                ink::clear()
            }
        })
        .bg(move || {
            if store.settings_open.get() {
                ink::card()
            } else {
                ink::clear()
            }
        })
    };

    let style_switch = move || {
        segmented_bar()
            .child(segment(
                "Field",
                move || store.style.get() == StyleEdition::Field,
                move || {
                    if store.style.get_untracked() != StyleEdition::Field {
                        store.toggle_style();
                    }
                },
            ))
            .child(segment(
                "Swiss",
                move || store.style.get() == StyleEdition::Swiss,
                move || {
                    if store.style.get_untracked() != StyleEdition::Swiss {
                        store.toggle_style();
                    }
                },
            ))
    };

    let theme_dial = move || {
        row()
            .gap(px(4.0))
            .pl(px(4.0))
            .child(
                components::apply_font(text("Light"), components::chrome_font())
                    .text_size(px(9.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || {
                        if store.theme.get() == ThemeMode::Light {
                            ink::text()
                        } else {
                            ink::muted()
                        }
                    }),
            )
            .child(hardware::rotary_knob(
                22.0,
                move || {
                    if store.theme.get() == ThemeMode::Dark {
                        42.0
                    } else {
                        -42.0
                    }
                },
                true,
                move || store.toggle_theme(),
            ))
            .child(
                components::apply_font(text("Dark"), components::chrome_font())
                    .text_size(px(9.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || {
                        if store.theme.get() == ThemeMode::Dark {
                            ink::text()
                        } else {
                            ink::muted()
                        }
                    }),
            )
    };

    view()
        .relative()
        .overflow_hidden()
        .h(px(BAR))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .pl(move || px(title_bar().left.0.max(76.0) + 10.0))
        .pr(px(12.0))
        .bg(ink::sidebar())
        .child(desk::panel_layer())
        .child(
            row()
                .gap(px(5.0))
                .child(
                    components::apply_font(text("ALAN"), components::chrome_font())
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .letter_spacing(px(2.2))
                        .text_color(ink::text()),
                )
                .child(
                    view()
                        .w(px(4.5))
                        .h(px(4.5))
                        .rounded(px(2.25))
                        .bg(ink::klein()),
                )
                .child(
                    text("9")
                        .font_family(MONO)
                        .tabular_nums()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink::muted()),
                ),
        )
        .child(when(
            move || store.settings_open.get(),
            || {
                row()
                    .gap(px(8.0))
                    .child(caption("/"))
                    .child(small("Settings & Extensions"))
            },
        ))
        .child(when(
            move || !store.settings_open.get() && has_stage_target(),
            move || {
                row()
                    .gap(px(6.0))
                    .child(caption("/"))
                    .child(
                        text(move || {
                            if let Some(i) = store.focused() {
                                i.label()
                            } else if let Some(p) = store.focused_project() {
                                p.display_name()
                            } else {
                                String::new()
                            }
                        })
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink::text()),
                    )
                    .child(caption("/"))
                    .child(button_sized("Root", Tone::Quiet, BtnSize::Xs, move || {
                        store.stage_tab.set(StageTab::Conversation);
                        if let Some(i) = store.focused()
                            && !i.snap.root_agent.is_empty()
                            && i.agent_path() != i.snap.root_agent
                        {
                            let k = i.key().to_string();
                            store.focus_agent(&k, i.snap.root_agent);
                        }
                    }))
                    .child(when(in_subagent, move || {
                        row().gap(px(4.0)).child(caption("▸")).child(mono(move || {
                            store
                                .focused()
                                .and_then(|i| i.pid_badge())
                                .unwrap_or_default()
                        }))
                    }))
                    .child(when(is_tty, || {
                        view()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(ink::line())
                            .bg(ink::well())
                            .child(
                                text("tty")
                                    .font_family(MONO)
                                    .text_size(px(9.5))
                                    .text_color(ink::muted()),
                            )
                    }))
            },
        ))
        .child(oled(oled_led, oled_text))
        .child(view().flex_1().min_w(px(24.0)).h_full().window_drag(true))
        .child(when(
            move || store.toast.get().is_some(),
            move || {
                let note = text(move || {
                    store
                        .toast
                        .get()
                        .map(|(m, ok)| {
                            let single = preview(&m, 48);
                            if ok { single } else { format!("! {single}") }
                        })
                        .unwrap_or_default()
                })
                .font_family(MONO)
                .text_size(px(10.5))
                .line_height(px(14.0))
                .text_color(move || {
                    if store.toast.get().is_some_and(|(_, ok)| ok) {
                        ink::klein()
                    } else {
                        ink::danger()
                    }
                });
                tactile::reveal(
                    view()
                        .px(px(6.0))
                        .max_w(px(340.0))
                        .max_h(px(20.0))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .child(note),
                    0.0,
                    3.0,
                    None,
                    tactile::MESSAGE_MS,
                    false,
                )
            },
        ))
        .child(when(
            move || !store.settings_open.get(),
            move || {
                row()
                    .gap(px(4.0))
                    .child(when(has_stage_target, move || {
                        row()
                            .gap(px(4.0))
                            .child(
                                segmented_bar()
                                    .child(segment(
                                        "Chat",
                                        move || store.stage_tab.get() == StageTab::Conversation,
                                        move || store.stage_tab.set(StageTab::Conversation),
                                    ))
                                    .child(segment(
                                        "Tape",
                                        move || store.stage_tab.get() == StageTab::Tape,
                                        move || store.stage_tab.set(StageTab::Tape),
                                    )),
                            )
                            .child(when(
                                move || store.stage_tab.get() == StageTab::Changes,
                                move || {
                                    button_sized(
                                        "Changes ✕",
                                        Tone::Plain,
                                        BtnSize::Xs,
                                        move || store.stage_tab.set(StageTab::Conversation),
                                    )
                                },
                            ))
                    }))
                    .child(when(has_focus, move || {
                        row()
                            .gap(px(4.0))
                            .child(when(is_running, move || {
                                button_sized("Stop", Tone::Danger, BtnSize::Xs, move || {
                                    store.interrupt()
                                })
                                .gap(px(4.0))
                                .child(
                                    hardware::transport_symbol(
                                        hardware::TransportKind::Stop,
                                        ink::danger(),
                                        8.5,
                                    ),
                                )
                            }))
                            .child(when(queue_paused, move || {
                                button_sized("Continue", Tone::Primary, BtnSize::Xs, move || {
                                    store.continue_queue()
                                })
                            }))
                    }))
                    .child(
                        button_sized("⌘K", Tone::Quiet, BtnSize::Xs, move || {
                            store.mount_picker_open.set(false);
                            store.palette_open.update(|open| *open = !*open);
                        })
                        .border_color(ink::line()),
                    )
                    .child(button_sized(
                        move || format!("Mounts · {}", mount_count()),
                        Tone::Quiet,
                        BtnSize::Xs,
                        move || {
                            if store.drawer_open.get_untracked()
                                && store.drawer_tab.get_untracked() == DrawerTab::Mnt
                            {
                                store.close_drawer();
                            } else {
                                store.open_drawer(DrawerTab::Mnt);
                            }
                        },
                    ))
                    .child(button_sized("Files", Tone::Quiet, BtnSize::Xs, move || {
                        if store.drawer_open.get_untracked()
                            && store.drawer_tab.get_untracked() == DrawerTab::Fs
                        {
                            store.close_drawer();
                        } else {
                            store.open_drawer(DrawerTab::Fs);
                        }
                    }))
                    .child(rack_switch())
                    .child(style_switch())
                    .child(theme_dial())
                    .child(settings_btn())
            },
        ))
        .child(when(
            move || store.settings_open.get(),
            move || {
                row()
                    .gap(px(4.0))
                    .child(style_switch())
                    .child(theme_dial())
                    .child(settings_btn())
            },
        ))
}
