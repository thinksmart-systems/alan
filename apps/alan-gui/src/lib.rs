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

pub mod agent_bridge;
mod avatar;
mod canvas;
mod changes_view;
pub mod cli_bridge;
pub mod client;
mod components;
pub mod control_ipc;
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

use agent_bridge::{base_state, ids, record_parts_handle};
use components::{
    BtnSize, MONO, Tone, body, button, button_sized, button_sized_view, caption, card, column,
    divider_h, divider_v, hairline, ink, kbd, modal_chassis, mono, oled, path, row, section,
    segment, segment_view, segmented_bar, small, status_led, sunken,
};
use host_runner::{LaunchMode, Posture};
use model::{Activity, RequestKind, is_reject, option_label};
use nsh_core::desktop::{MenuRole, TitleBarOptions, TitleBarStyle, WindowAttributes};
use nsh_core::element::desktop::{
    MenuItem, cancel_quit_request, on_quit_request, set_application_menu, title_bar, window,
};
use nsh_core::element::input;
use nsh_core::keymap::{OverFocused, When};
use nsh_core::prelude::*;
use nsh_ui_agent::{ActionOutcome, OffPageDescriptor};
use nsh_ui_nsh::{
    ButtonParts, ButtonPartsConfig, DialogParts, DialogPartsConfig, DisclosureParts,
    DisclosurePartsConfig, InputParts, InputPartsConfig, LayerDismissReason, SelectParts,
    StatusParts, StatusPartsConfig, SwitchParts, TabsParts, TabsPartsConfig, use_button_parts,
    use_dialog_parts, use_disclosure_parts, use_input_parts, use_layer_stack, use_part,
    use_revealed_scope_unit, use_status_parts, use_tabs_parts,
};
use serde_json::{Value, json};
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
    let _agent_registry = agent_bridge::install_agent_bridge(store);
    control_ipc::start_control_servers(store);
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
                        let backdrop = view()
                            .absolute()
                            .top(px(0.0))
                            .left(px(0.0))
                            .w_full()
                            .h_full()
                            .bg(ink::backdrop());
                        let backdrop = if let Some(d) = use_part::<DialogParts>(ids::PALETTE_OPEN) {
                            d.bind_backdrop(backdrop)
                        } else {
                            backdrop.on_press(move || store.palette_open.set(false))
                        };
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
                            .child(backdrop)
                            .child(palette::render(store))
                    },
                ))
                .child(when(
                    move || store.mount_picker_open.get(),
                    move || {
                        let backdrop = view()
                            .absolute()
                            .top(px(0.0))
                            .left(px(0.0))
                            .w_full()
                            .h_full()
                            .bg(ink::backdrop());
                        let backdrop =
                            if let Some(d) = use_part::<DialogParts>(ids::MOUNT_PICKER_OPEN) {
                                d.bind_backdrop(backdrop)
                            } else {
                                backdrop.on_press(move || store.close_mount_picker())
                            };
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
                            .child(backdrop)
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
    let dialog = use_part::<DialogParts>(ids::OPEN_PROMPT_DIALOG);
    let mut sheet = card()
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
                    store.close_open_prompt()
                }))
                .child(button_sized(
                    "Start Host",
                    Tone::Primary,
                    BtnSize::Md,
                    move || {
                        if let Some((dir, mode, posture)) = store.open_prompt.get_untracked() {
                            store.close_open_prompt();
                            store.open_project(dir, mode, posture);
                        }
                    },
                )),
        );
    if let Some(d) = &dialog {
        (sheet, _) = d.bind_content(sheet);
    }
    modal_backdrop(
        store,
        dialog,
        tactile::reveal(sheet, 0.0, -6.0, Some(0.97), tactile::PALETTE_MS, false),
    )
}

fn confirm_quit_modal(store: Store) -> View {
    let dialog = use_part::<DialogParts>(ids::CONFIRM_QUIT);
    let mut sheet = card()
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
    if let Some(d) = &dialog {
        (sheet, _) = d.bind_content(sheet);
    }
    modal_backdrop(
        store,
        dialog,
        tactile::reveal(sheet, 0.0, -6.0, Some(0.97), tactile::PALETTE_MS, false),
    )
}

fn modal_backdrop(store: Store, dialog_parts: Option<DialogParts>, dialog: View) -> View {
    let backdrop = view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .bg(ink::backdrop());
    let backdrop = if let Some(d) = dialog_parts {
        d.bind_backdrop(backdrop)
    } else {
        backdrop.on_press(move || {
            store.close_open_prompt();
            if store.confirm_quit.get_untracked() {
                store.confirm_quit.set(false);
                cancel_quit_request();
            }
        })
    };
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
        .child(backdrop)
        .child(dialog)
}

/// Unified `Esc` LIFO cascade routed through `AgentLayerStack`:
/// `confirm_quit` -> `mount_picker` -> `open_prompt` -> `palette` -> `settings` ->
/// `yield_inspect` -> unpinned `rack_bay` -> `StageTab::Conversation` -> interrupt running agent.
pub(crate) fn handle_escape(store: Store) {
    if let Some(layers) = use_layer_stack()
        && layers.dismiss_top(LayerDismissReason::EscapeKey).is_some()
    {
        return;
    }
    if store.stage_tab.get_untracked() != state::StageTab::Conversation {
        store.stage_tab.set(state::StageTab::Conversation);
    } else if store
        .focused()
        .is_some_and(|i| i.snap.activity == Activity::Running)
    {
        store.interrupt();
    }
}

fn current_oled_text(store: Store) -> String {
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
}

pub(crate) fn register_yield_and_topbar_controls(store: Store) {
    let yield_inspect = use_disclosure_parts(
        DisclosurePartsConfig::new(
            ids::YIELD_INSPECT_OPEN,
            "Yield Inspect",
            move || untracked(|| store.yield_inspect_open.try_get()).unwrap_or(false),
            move |open| {
                store.yield_inspect_open.set(open);
                Ok(())
            },
        )
        .section("Yield")
        .reveals(true)
        .off_page(vec![
            OffPageDescriptor::new("status")
                .id(ids::YIELD_INSPECT_DETAIL)
                .label("Yield Inspect Detail")
                .section("Yield"),
        ]),
    );
    record_parts_handle(yield_inspect.handle());
    if let Some(layers) = use_layer_stack() {
        layers.register_layer(
            "alan.yield.inspect_open",
            store.yield_inspect_open,
            move |_reason| {
                store.yield_inspect_open.set(false);
            },
        );
    }
    use_revealed_scope_unit(
        move || store.yield_inspect_open.get(),
        move || {
            let detail = use_status_parts(
                StatusPartsConfig::new(
                    ids::YIELD_INSPECT_DETAIL,
                    "Yield Inspect Detail",
                    move || {
                        untracked(|| {
                            let mut map = base_state(ids::YIELD_INSPECT_DETAIL);
                            if let Some((_, _, att)) = store.current_yield() {
                                map.insert("title".into(), Value::String(att.request.title));
                                map.insert(
                                    "detail".into(),
                                    att.request.detail.map_or(Value::Null, Value::String),
                                );
                                map.insert(
                                    "reason".into(),
                                    att.request.reason.map_or(Value::Null, Value::String),
                                );
                                map.insert(
                                    "capability".into(),
                                    att.request.capability.map_or(Value::Null, Value::String),
                                );
                            }
                            map
                        })
                    },
                )
                .section("Yield")
                .reveal_by(ids::YIELD_INSPECT_OPEN, true),
            );
            record_parts_handle(detail.handle());
        },
    );

    let yield_current = use_status_parts(
        StatusPartsConfig::new(ids::YIELD_CURRENT, "Active Yield Summary", move || {
            untracked(|| {
                let mut map = base_state(ids::YIELD_CURRENT);
                let len = store.attention().len();
                map.insert("count".into(), json!(len));
                if let Some((idx, _, att)) = store.current_yield() {
                    map.insert("index".into(), json!(idx));
                    map.insert("instance_key".into(), Value::String(att.key));
                    map.insert("request_id".into(), Value::String(att.request.id));
                    map.insert("source".into(), Value::String(att.source));
                    map.insert("title".into(), Value::String(att.request.title));
                    map.insert("instance".into(), Value::String(att.instance_label));
                    map.insert("agent".into(), Value::String(att.agent));
                    map.insert(
                        "kind".into(),
                        Value::String(
                            match att.request.kind {
                                RequestKind::Confirmation => "confirmation",
                                _ => "input",
                            }
                            .to_string(),
                        ),
                    );
                } else {
                    map.insert("title".into(), Value::Null);
                }
                map
            })
        })
        .section("Yield")
        .text_fn(move || {
            untracked(|| {
                store
                    .current_yield()
                    .map(|(idx, len, att)| {
                        vec![format!(
                            "[{}/{}] {} · {}",
                            idx + 1,
                            len,
                            att.instance_label,
                            att.request.title
                        )]
                    })
                    .unwrap_or_default()
            })
        }),
    );
    record_parts_handle(yield_current.handle());

    let yield_next = use_button_parts(
        ButtonPartsConfig::new(ids::YIELD_NEXT, "Next Yield", move || {
            store.next_yield();
            Ok(())
        })
        .section("Yield"),
    );
    record_parts_handle(yield_next.handle());

    let yield_prev = use_button_parts(
        ButtonPartsConfig::new(ids::YIELD_PREV, "Previous Yield", move || {
            store.prev_yield();
            Ok(())
        })
        .section("Yield"),
    );
    record_parts_handle(yield_prev.handle());

    let yield_jump = use_button_parts(
        ButtonPartsConfig::with_args(ids::YIELD_JUMP, "Jump to Yield", move |_, _| {
            let Some((_, _, att)) = untracked(|| store.current_yield()) else {
                return ActionOutcome::Error("no active yield request".into());
            };
            store.jump_to_yield(&att);
            ActionOutcome::Ok
        })
        .section("Yield")
        .on_ui_press(move || {
            if let Some((_, _, att)) = store.current_yield() {
                store.jump_to_yield(&att);
            }
            Ok(())
        }),
    );
    record_parts_handle(yield_jump.handle());

    let yield_answer_draft = use_input_parts(
        InputPartsConfig::new(
            ids::YIELD_ANSWER_DRAFT,
            "Yield Answer Draft",
            move || untracked(|| store.answer_draft.try_get()).unwrap_or_default(),
            move |next| {
                store.answer_draft.set(next.to_string());
                Ok(())
            },
        )
        .section("Yield")
        .on_clear(move || {
            store.answer_draft.set(String::new());
            Ok(())
        }),
    );
    record_parts_handle(yield_answer_draft.handle());

    let yield_approve = use_button_parts(
        ButtonPartsConfig::with_args(ids::YIELD_APPROVE, "Approve Yield", move |_, args| {
            let pending = untracked(|| store.attention());
            let (att, choice_override) = match resolve_confirmed_yield_target(&pending, args) {
                Ok(target) => target,
                Err(msg) => return ActionOutcome::Error(msg),
            };
            let choice = choice_override
                .filter(|s| !is_reject(s))
                .map(ToOwned::to_owned)
                .or_else(|| att.request.choices().into_iter().find(|c| !is_reject(c)))
                .unwrap_or_else(|| "approve".into());
            store.respond(att, &choice);
            ActionOutcome::Ok
        })
        .section("Yield")
        .confirm("Approve the referenced Alan yield request?")
        .on_ui_press(move || {
            if let Some((_, _, att)) = store.current_yield() {
                let choice = att
                    .request
                    .choices()
                    .into_iter()
                    .find(|c| !is_reject(c))
                    .unwrap_or_else(|| "approve".into());
                store.respond(&att, &choice);
            }
            Ok(())
        }),
    );
    record_parts_handle(yield_approve.handle());

    let yield_deny = use_button_parts(
        ButtonPartsConfig::with_args(ids::YIELD_DENY, "Deny Yield", move |_, args| {
            let pending = untracked(|| store.attention());
            let (att, choice_override) = match resolve_confirmed_yield_target(&pending, args) {
                Ok(target) => target,
                Err(msg) => return ActionOutcome::Error(msg),
            };
            let choice = choice_override
                .filter(|s| is_reject(s))
                .map(ToOwned::to_owned)
                .or_else(|| att.request.choices().into_iter().find(|c| is_reject(c)))
                .unwrap_or_else(|| "reject".into());
            store.respond(att, &choice);
            ActionOutcome::Ok
        })
        .section("Yield")
        .confirm("Deny the referenced Alan yield request?")
        .on_ui_press(move || {
            if let Some((_, _, att)) = store.current_yield() {
                let choice = att
                    .request
                    .choices()
                    .into_iter()
                    .find(|c| is_reject(c))
                    .unwrap_or_else(|| "reject".into());
                store.respond(&att, &choice);
            }
            Ok(())
        }),
    );
    record_parts_handle(yield_deny.handle());

    let yield_answer = use_button_parts(
        ButtonPartsConfig::with_args(ids::YIELD_ANSWER, "Submit Yield Answer", move |_, args| {
            let pending = untracked(|| store.attention());
            let (att, answer_override) = match resolve_confirmed_yield_target(&pending, args) {
                Ok(target) => target,
                Err(msg) => return ActionOutcome::Error(msg),
            };
            let answer = answer_override
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| untracked(|| store.answer_draft.try_get()).unwrap_or_default());
            if answer.trim().is_empty() {
                return ActionOutcome::Error("yield answer cannot be empty".into());
            }
            store.respond(att, &answer);
            ActionOutcome::Ok
        })
        .section("Yield")
        .confirm("Submit answer to the referenced Alan yield request?")
        .on_ui_press(move || {
            if let Some((_, _, att)) = store.current_yield() {
                let ans = store.answer_draft.get_untracked();
                if !ans.trim().is_empty() {
                    store.respond(&att, &ans);
                }
            }
            Ok(())
        }),
    );
    record_parts_handle(yield_answer.handle());

    let topbar_oled = use_status_parts(
        StatusPartsConfig::new(ids::TOPBAR_OLED, "Topbar OLED Readout", move || {
            untracked(|| {
                let mut map = base_state(ids::TOPBAR_OLED);
                map.insert("readout".into(), Value::String(current_oled_text(store)));
                map
            })
        })
        .section("Stage")
        .text_fn(move || vec![untracked(|| current_oled_text(store))]),
    );
    record_parts_handle(topbar_oled.handle());

    let stage_tab = use_tabs_parts(
        TabsPartsConfig::from_choice(ids::STAGE_TAB, "Stage Tab", store.stage_tab, move |next| {
            store.stage_tab.set(next);
            Ok(())
        })
        .section("Stage")
        .off_page_for("tape", tape_view::tape_filter_off_page()),
    );
    record_parts_handle(stage_tab.handle());
}

pub(crate) fn resolve_confirmed_yield_target<'a, 'b>(
    pending: &'a [state::Attention],
    args: &'b [Value],
) -> Result<(&'a state::Attention, Option<&'b str>), String> {
    let Some(obj) = args.first().and_then(Value::as_object) else {
        return Err(
            "yield confirmation requires target identity object {\"instance_key\", \"agent\", \"request_id\"}"
                .to_string(),
        );
    };
    let req_field = |primary: &str, alias: Option<&str>| -> Option<&str> {
        obj.get(primary)
            .or_else(|| alias.and_then(|k| obj.get(k)))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let Some(instance_key) = req_field("instance_key", Some("key")) else {
        return Err("yield confirmation requires non-empty `instance_key`".to_string());
    };
    let Some(agent) = req_field("agent", None) else {
        return Err("yield confirmation requires non-empty `agent`".to_string());
    };
    let Some(request_id) = req_field("request_id", Some("requestId")) else {
        return Err("yield confirmation requires non-empty `request_id`".to_string());
    };
    let att = pending
        .iter()
        .find(|a| a.key == instance_key && a.agent == agent && a.request.id == request_id)
        .ok_or_else(|| {
            format!("stale or unknown yield target ({instance_key} · {agent} · {request_id})")
        })?;
    let value_override = obj
        .get("choice")
        .or_else(|| obj.get("answer"))
        .and_then(Value::as_str)
        .or_else(|| args.get(1).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    Ok((att, value_override))
}

pub(crate) fn register_open_prompt_control(store: Store) {
    effect(move || {
        store
            .open_prompt_open
            .set(store.open_prompt.with(|opt| opt.is_some()));
    });
    let dialog = use_dialog_parts(
        DialogPartsConfig::new(
            ids::OPEN_PROMPT_DIALOG,
            "Open Project Sheet",
            store.open_prompt_open,
            move |open| {
                if !open {
                    store.close_open_prompt();
                }
            },
        )
        .section("Project Rack"),
    );
    record_parts_handle(dialog.handle());
}

pub(crate) fn register_confirm_quit_control(store: Store) {
    let dialog = use_dialog_parts(
        DialogPartsConfig::new(
            ids::CONFIRM_QUIT,
            "Quit Confirmation",
            store.confirm_quit,
            move |open| {
                store.confirm_quit.set(open);
                if !open {
                    cancel_quit_request();
                }
            },
        )
        .section("App"),
    );
    record_parts_handle(dialog.handle());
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
    on_key_with(
        "escape",
        KeyOptions {
            when: When::Always,
            over_focused: OverFocused::Always,
            ..Default::default()
        },
        move |_| handle_escape(store),
    );
}

/// Global `36px` orange `Needs You` Yield Bar directly below the topbar, shown
/// only when cross-project or active blocking Yields exist.
fn yield_bar(store: Store) -> View {
    let yield_current_parts = use_part::<StatusParts>(ids::YIELD_CURRENT);
    let yield_prev_parts = use_part::<ButtonParts>(ids::YIELD_PREV);
    let yield_next_parts = use_part::<ButtonParts>(ids::YIELD_NEXT);
    let yield_approve_parts = use_part::<ButtonParts>(ids::YIELD_APPROVE);
    let yield_deny_parts = use_part::<ButtonParts>(ids::YIELD_DENY);
    let yield_inspect_parts = use_part::<DisclosureParts>(ids::YIELD_INSPECT_OPEN);
    let yield_jump_parts = use_part::<ButtonParts>(ids::YIELD_JUMP);
    let yield_answer_draft_parts = use_part::<InputParts>(ids::YIELD_ANSWER_DRAFT);

    view().child(when(
        move || !store.settings_open.get() && !store.attention().is_empty(),
        move || {
            let prev_btn = if let Some(p) = &yield_prev_parts {
                p.bind_trigger(button_sized_view("‹", Tone::Quiet, BtnSize::Xs))
            } else {
                button_sized("‹", Tone::Quiet, BtnSize::Xs, move || store.prev_yield())
            };
            let next_btn = if let Some(p) = &yield_next_parts {
                p.bind_trigger(button_sized_view("›", Tone::Quiet, BtnSize::Xs))
            } else {
                button_sized("›", Tone::Quiet, BtnSize::Xs, move || store.next_yield())
            };
            let inspect_btn = if let Some(d) = &yield_inspect_parts {
                d.bind_trigger(
                    button_sized_view(
                        move || {
                            if store.yield_inspect_open.get() {
                                "Hide"
                            } else {
                                "Inspect"
                            }
                        },
                        Tone::Plain,
                        BtnSize::Xs,
                    ),
                    "Inspect Yield",
                )
            } else {
                button_sized(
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
                )
            };
            let jump_btn = if let Some(j) = &yield_jump_parts {
                j.bind_trigger(button_sized_view("Jump ↗", Tone::Plain, BtnSize::Xs))
            } else {
                button_sized("Jump ↗", Tone::Plain, BtnSize::Xs, move || {
                    if let Some((_, _, att)) = store.current_yield() {
                        store.jump_to_yield(&att);
                    }
                })
            };

            let mut bar = view()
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
                .child(when(move || store.attention().len() > 1, {
                    let prev_btn = prev_btn.clone();
                    let next_btn = next_btn.clone();
                    move || {
                        row()
                            .gap(px(2.0))
                            .child(prev_btn.clone())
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
                            .child(next_btn.clone())
                    }
                }))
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
                    {
                        let yield_approve_parts = yield_approve_parts.clone();
                        let yield_deny_parts = yield_deny_parts.clone();
                        move || {
                            let approve_btn = if let Some(p) = &yield_approve_parts {
                                p.bind_trigger(button_sized_view(
                                    "Approve",
                                    Tone::Primary,
                                    BtnSize::Xs,
                                ))
                            } else {
                                button_sized("Approve", Tone::Primary, BtnSize::Xs, move || {
                                    if let Some((_, _, att)) = store.current_yield() {
                                        let choice = att
                                            .request
                                            .choices()
                                            .into_iter()
                                            .find(|c| !is_reject(c))
                                            .unwrap_or_else(|| "approve".into());
                                        store.respond(&att, &choice);
                                    }
                                })
                            };
                            let deny_btn = if let Some(p) = &yield_deny_parts {
                                p.bind_trigger(button_sized_view("Deny", Tone::Danger, BtnSize::Xs))
                            } else {
                                button_sized("Deny", Tone::Danger, BtnSize::Xs, move || {
                                    if let Some((_, _, att)) = store.current_yield() {
                                        let choice = att
                                            .request
                                            .choices()
                                            .into_iter()
                                            .find(|c| is_reject(c))
                                            .unwrap_or_else(|| "reject".into());
                                        store.respond(&att, &choice);
                                    }
                                })
                            };
                            row().gap(px(4.0)).child(approve_btn).child(deny_btn)
                        }
                    },
                ))
                .child(inspect_btn)
                .child(jump_btn)
                .child(kbd("⌘J"));
            if let Some(st) = &yield_current_parts {
                bar = st.bind_status(bar);
            }

            let inspect_panel = when(move || store.yield_inspect_open.get(), {
                let yield_inspect_parts = yield_inspect_parts.clone();
                let yield_answer_draft_parts = yield_answer_draft_parts.clone();
                move || {
                    let list = view().child(each(
                        move || {
                            store
                                .current_yield()
                                .map(|(_, _, att)| vec![att])
                                .unwrap_or_default()
                        },
                        |att: &state::Attention| att.identity(),
                        {
                            let yield_answer_draft_parts = yield_answer_draft_parts.clone();
                            move |item: ReadSignal<state::Attention>, _| {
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
                                    let ans_input = {
                                        let inp = input()
                                            .placeholder("Type answer and press Enter…")
                                            .value(move || store.answer_draft.get())
                                            .on_submit(move |_: &str| {
                                                let ans = store.answer_draft.get_untracked();
                                                if !ans.trim().is_empty() {
                                                    store.respond(&att_for_enter, &ans);
                                                }
                                            });
                                        if let Some(p) = &yield_answer_draft_parts {
                                            p.bind_text_input(inp)
                                        } else {
                                            inp.on_change(move |v: &str| {
                                                store.answer_draft.set(v.to_string())
                                            })
                                        }
                                    };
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
                                                    .child(ans_input),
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
                                            .child(small(
                                                "Multi-question form — continue in Terminal.",
                                            ))
                                            .child(button_sized(
                                                "Terminal ↗",
                                                Tone::Plain,
                                                BtnSize::Xs,
                                                move || store.copy_attach(),
                                            )),
                                    );
                                }
                                column().child(hairline()).child(box_col)
                            }
                        },
                    ));
                    if let Some(d) = &yield_inspect_parts {
                        d.bind_content(list)
                    } else {
                        list
                    }
                }
            });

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
    let oled_parts = use_part::<StatusParts>(ids::TOPBAR_OLED);
    let stage_tab_parts = use_part::<TabsParts>(ids::STAGE_TAB);
    let rack_layout_parts = use_part::<SelectParts>(ids::RACK_LAYOUT);
    let style_parts = use_part::<SelectParts>(ids::SETTINGS_STYLE);
    let theme_parts = use_part::<SwitchParts>(ids::SETTINGS_THEME);
    let settings_dialog = use_part::<DialogParts>(ids::SETTINGS_OPEN);
    let palette_dialog = use_part::<DialogParts>(ids::PALETTE_OPEN);
    let interrupt_parts = use_part::<ButtonParts>(ids::COMPOSER_INTERRUPT);
    let continue_parts = use_part::<ButtonParts>(ids::COMPOSER_CONTINUE_QUEUE);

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

    let oled_text = move || current_oled_text(store);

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
        let mut bar = segmented_bar()
            .child(if let Some(p) = &rack_layout_parts {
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
            })
            .child(if let Some(p) = &rack_layout_parts {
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
            });
        if let Some(p) = &rack_layout_parts {
            bar = p.bind_group(bar);
        }
        bar
    };

    let settings_btn = move || {
        let btn = if let Some(d) = &settings_dialog {
            d.bind_trigger(
                button_sized_view("⚙", Tone::Quiet, BtnSize::Xs),
                "Settings & Extensions",
            )
        } else {
            button_sized("⚙", Tone::Quiet, BtnSize::Xs, move || {
                if store.settings_open.get_untracked() {
                    store.settings_open.set(false);
                } else {
                    store.open_settings();
                }
            })
        };
        btn.border_color(move || {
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
                    move || {
                        if store.style.get_untracked() != StyleEdition::Field {
                            store.toggle_style();
                        }
                    },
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
                    move || {
                        if store.style.get_untracked() != StyleEdition::Swiss {
                            store.toggle_style();
                        }
                    },
                )
            });
        if let Some(p) = &style_parts {
            bar = p.bind_group(bar);
        }
        bar
    };

    let theme_dial = move || {
        let dial_knob = if let Some(sw) = &theme_parts {
            sw.bind(hardware::rotary_knob_view(
                22.0,
                move || {
                    if store.theme.get() == ThemeMode::Dark {
                        42.0
                    } else {
                        -42.0
                    }
                },
                true,
            ))
        } else {
            hardware::rotary_knob(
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
            )
        };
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
            .child(dial_knob)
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
        .child({
            let o = oled(oled_led, oled_text);
            if let Some(p) = &oled_parts {
                p.bind_status(o)
            } else {
                o
            }
        })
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
        .child(when(move || !store.settings_open.get(), {
            let stage_tab_parts = stage_tab_parts.clone();
            let interrupt_parts = interrupt_parts.clone();
            let continue_parts = continue_parts.clone();
            let palette_dialog = palette_dialog.clone();
            let rack_switch = rack_switch.clone();
            let style_switch = style_switch.clone();
            let theme_dial = theme_dial.clone();
            let settings_btn = settings_btn.clone();
            move || {
                let stage_bar = {
                    let stage_tab_parts = stage_tab_parts.clone();
                    move || {
                        let mut tabs_bar = segmented_bar()
                            .child(if let Some(p) = &stage_tab_parts {
                                p.bind_trigger(
                                    segment_view("Chat", move || {
                                        store.stage_tab.get() == StageTab::Conversation
                                    }),
                                    "conversation",
                                    "Chat",
                                )
                            } else {
                                segment(
                                    "Chat",
                                    move || store.stage_tab.get() == StageTab::Conversation,
                                    move || store.stage_tab.set(StageTab::Conversation),
                                )
                            })
                            .child(if let Some(p) = &stage_tab_parts {
                                p.bind_trigger(
                                    segment_view("Tape", move || {
                                        store.stage_tab.get() == StageTab::Tape
                                    }),
                                    "tape",
                                    "Tape",
                                )
                            } else {
                                segment(
                                    "Tape",
                                    move || store.stage_tab.get() == StageTab::Tape,
                                    move || store.stage_tab.set(StageTab::Tape),
                                )
                            });
                        if let Some(p) = &stage_tab_parts {
                            tabs_bar = p.bind_list(tabs_bar);
                        }
                        let changes_close = if let Some(p) = &stage_tab_parts {
                            p.bind_trigger(
                                button_sized_view("Changes ✕", Tone::Plain, BtnSize::Xs),
                                "conversation",
                                "Chat",
                            )
                        } else {
                            button_sized("Changes ✕", Tone::Plain, BtnSize::Xs, move || {
                                store.stage_tab.set(StageTab::Conversation)
                            })
                        };
                        row().gap(px(4.0)).child(tabs_bar).child(when(
                            move || store.stage_tab.get() == StageTab::Changes,
                            move || changes_close.clone(),
                        ))
                    }
                };
                let palette_btn = if let Some(d) = &palette_dialog {
                    d.bind_trigger(
                        button_sized_view("⌘K", Tone::Quiet, BtnSize::Xs),
                        "Command Palette",
                    )
                } else {
                    button_sized("⌘K", Tone::Quiet, BtnSize::Xs, move || {
                        store.mount_picker_open.set(false);
                        store.palette_open.update(|open| *open = !*open);
                    })
                }
                .border_color(ink::line());
                row()
                    .gap(px(4.0))
                    .child(when(has_stage_target, stage_bar))
                    .child(when(has_focus, {
                        let interrupt_parts = interrupt_parts.clone();
                        let continue_parts = continue_parts.clone();
                        move || {
                            let interrupt_parts = interrupt_parts.clone();
                            let continue_parts = continue_parts.clone();
                            row()
                                .gap(px(4.0))
                                .child(when(is_running, move || {
                                    let btn = if let Some(p) = &interrupt_parts {
                                        p.bind_trigger(button_sized_view(
                                            "Stop",
                                            Tone::Danger,
                                            BtnSize::Xs,
                                        ))
                                    } else {
                                        button_sized("Stop", Tone::Danger, BtnSize::Xs, move || {
                                            store.interrupt()
                                        })
                                    };
                                    btn.gap(px(4.0)).child(hardware::transport_symbol(
                                        hardware::TransportKind::Stop,
                                        ink::danger(),
                                        8.5,
                                    ))
                                }))
                                .child(when(queue_paused, move || {
                                    if let Some(p) = &continue_parts {
                                        p.bind_trigger(button_sized_view(
                                            "Continue",
                                            Tone::Primary,
                                            BtnSize::Xs,
                                        ))
                                    } else {
                                        button_sized(
                                            "Continue",
                                            Tone::Primary,
                                            BtnSize::Xs,
                                            move || store.continue_queue(),
                                        )
                                    }
                                }))
                        }
                    }))
                    .child(palette_btn)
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
            }
        }))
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
