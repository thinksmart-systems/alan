//! Alan.app: a file-tree-native HITE companion for running `alan` instances.
//!
//! The terminal stays primary. This App lists instances the user started,
//! attaches only on explicit choice, and projects owner files over aP:
//! Needs You decisions, the Root transcript, plan, receipts and X-Ray
//! evidence. Its only writes are the Client-view owner contracts.
//!
//! One scrolling desktop spans attached boots. Agent tiles, on-demand Namespace
//! views and the Dock share geometry and project only owner-backed state.

mod activity;
pub mod agent_bridge;
mod avatar;
mod canvas;
mod changes_view;
pub mod cli_bridge;
pub mod client;
mod components;
pub mod control_ipc;
mod desktop;
pub mod discovery;
pub mod host_runner;
mod inspector;
pub mod model;
mod palette;
mod prefs;
pub mod rail;
mod settings;
pub mod state;
mod store_cli;
pub mod submissions;
pub mod tactile;
mod tape_view;
pub mod worker;

use agent_bridge::{base_state, ids, record_parts_handle};
use components::*;
use host_runner::{LaunchMode, Posture};
use model::{Activity, RequestKind, is_reject, option_label};
use nsh_core::desktop::{MenuRole, TitleBarOptions, TitleBarStyle, WindowAttributes};
use nsh_core::element::desktop::{MenuItem, on_quit_request, set_application_menu, window};
use nsh_core::element::input;
use nsh_core::keymap::{OverFocused, When};
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, OffPageDescriptor};
use nsh_ui_sdk::{
    AgentChoice, ButtonParts, ButtonPartsConfig, DialogParts, DialogPartsConfig, DisclosureParts,
    DisclosurePartsConfig, InputParts, InputPartsConfig, LayerDismissReason, StatusParts,
    StatusPartsConfig, TabsPartsConfig, use_button_parts, use_dialog_parts, use_disclosure_parts,
    use_input_parts, use_layer_stack, use_part, use_revealed_scope_unit, use_status_parts,
    use_tabs_parts,
};
use serde_json::{Value, json};
use state::{Store, ThemeMode, preview};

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
/// Explicit launch-time appearance (`--theme system|light|dark`).
pub fn theme_on_launch(theme: &str) {
    let _ = LAUNCH_THEME.set(state::parse_theme_mode(theme));
}

/// Explicit launch-time Settings Hub tab (`--settings mcp|routing|skills|memory|general`).
pub fn settings_on_launch(tab: &str) {
    let parsed = match tab.trim().to_ascii_lowercase().as_str() {
        "routing" => state::SettingsTab::Routing,
        "skills" => state::SettingsTab::Skills,
        "memory" => state::SettingsTab::Memory,
        "mcp" => state::SettingsTab::Mcp,
        _ => state::SettingsTab::General,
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

/// Explicit launch-time Inspector tab (`--drawer context|usage|files|closed`).
pub fn drawer_on_launch(drawer: &str) {
    let parsed = <state::DrawerTab as AgentChoice>::from_wire(drawer);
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

/// Mount the desktop and the persistent system-level controls.
#[component]
pub fn App() -> impl IntoElement {
    let store = Store::new();
    let saved_prefs = prefs::load();
    store.last_saved_project.set(saved_prefs.last_project_key);
    let initial_theme = LAUNCH_THEME
        .get()
        .copied()
        .or_else(|| {
            std::env::var("ALAN_GUI_THEME")
                .ok()
                .map(|t| state::parse_theme_mode(&t))
        })
        .or_else(|| saved_prefs.theme.as_deref().map(state::parse_theme_mode))
        .unwrap_or_default();
    store.theme.set(initial_theme);
    if let Some(posture) = saved_prefs
        .default_posture
        .as_deref()
        .and_then(Posture::from_wire)
    {
        store.default_posture.set(posture);
    }
    let initial_dark = initial_theme.resolve(dark());
    components::set_dark(initial_dark);
    set_tokens(
        nsh_base::tokens_of(Some(&components::theme_json(initial_dark))).expect("valid theme"),
    );
    effect(move || {
        set_color_scheme(match store.theme.get() {
            ThemeMode::System => Appearance::System,
            ThemeMode::Light => Appearance::Light,
            ThemeMode::Dark => Appearance::Dark,
        });
    });
    desktop::install(store);
    store.start();
    if let Some(dir) = LAUNCH_ATTACH.get() {
        match discovery::inspect_live(dir) {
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
        match <state::DrawerTab as AgentChoice>::from_wire(&drawer_env) {
            Some(tab) => {
                store.drawer_tab.set(tab);
                store.drawer_open.set(true);
            }
            None => store.drawer_open.set(false),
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
                "mcp" => state::SettingsTab::Mcp,
                _ => state::SettingsTab::General,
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
    let opened = signal(true);
    effect(move || {
        if !store.stop_failures.with(Vec::is_empty) || store.quitting.get() {
            opened.set(true);
        }
    });
    nsh_core::element::desktop::on_reopen(move || opened.set(true));
    on_quit_request(move || {
        store.request_quit();
        if store.confirm_quit.get_untracked() || store.quitting.get_untracked() {
            opened.set(true);
        }
    });
    shortcuts(store);
    let _agent_registry = agent_bridge::install_agent_bridge(store);
    control_ipc::start_control_servers(store);
    // A previous timer must never clear a more recent, different receipt.
    effect(move || {
        if let Some(receipt) = store.toast.get() {
            drop(set_timeout(std::time::Duration::from_secs(4), move || {
                if store.toast.get_untracked().as_ref() == Some(&receipt) {
                    store.toast.set(None);
                }
            }));
        }
    });
    effect(move || {
        if let Some(hint) = store.viewport_notice.get() {
            drop(set_timeout(std::time::Duration::from_secs(4), move || {
                if store.viewport_notice.get_untracked().as_ref() == Some(&hint) {
                    store.viewport_notice.set(None);
                }
            }));
        }
    });

    window()
        .id("main")
        .open(opened)
        .on_open_change(move |_| {
            if store.confirm_quit.get_untracked() {
                store.cancel_shutdown();
            }
            opened.set(false);
        })
        .title("Alan")
        .attributes(window_attributes())
        .default_size(size(px(1280.0), px(820.0)))
        .restore_bounds(true)
        .content(move || {
            let desktop = nsh_core::element::desktop::current_window();
            effect(move || {
                if store.confirm_quit.get()
                    || store.quitting.get()
                    || !store.stop_failures.with(Vec::is_empty)
                {
                    desktop.focus();
                }
            });
            view().flex().flex_col().flex_1().child(each(
                move || vec![store.theme.get().resolve(dark())],
                |dark_mode: &bool| *dark_mode,
                move |item, _| {
                    let dark_mode = item.get();
                    components::set_dark(dark_mode);
                    set_tokens(
                        nsh_base::tokens_of(Some(&components::theme_json(dark_mode)))
                            .expect("valid theme"),
                    );
                    workbench_root(store)
                },
            ))
        })
}

fn overlay(store: Store, open: impl Fn() -> bool + 'static, render: fn(Store) -> View) -> View {
    view()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .w_full()
        .h_full()
        .pointer_events(PointerEvents::BoxNone)
        .child(when(open, move || render(store)))
}

fn centered_layer(backdrop: View, content: View) -> View {
    view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(72.0))
        .child(backdrop)
        .child(content)
}

fn backdrop_view() -> View {
    view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .bg(ink::backdrop())
}

fn palette_overlay(store: Store) -> View {
    let backdrop = if let Some(d) = use_part::<DialogParts>(ids::PALETTE_OPEN) {
        d.bind_backdrop(backdrop_view())
    } else {
        backdrop_view().on_press(move || store.palette_open.set(false))
    };
    centered_layer(backdrop, palette::render(store))
}

fn mount_picker_overlay(store: Store) -> View {
    let backdrop = if let Some(d) = use_part::<DialogParts>(ids::MOUNT_PICKER_OPEN) {
        d.bind_backdrop(backdrop_view())
    } else {
        backdrop_view().on_press(move || store.close_mount_picker())
    };
    centered_layer(backdrop, palette::render_mount_picker(store))
}

fn workbench_root(store: Store) -> View {
    let workspace = move || {
        view()
            .flex()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(when(
                move || store.sidebar_open.get(),
                move || {
                    view()
                        .flex()
                        .flex_row()
                        .h_full()
                        .child(rail::render_sidebar(store))
                        .child(divider_v())
                },
            ))
            .child(
                view()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(yield_bar(store))
                    .child(desktop::render(store)),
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
    };
    let settings = move || {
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
                    .child(settings::render_page(store)),
            )
    };

    view()
        .flex()
        .flex_col()
        .flex_1()
        .bg(ink::window())
        .text_color(ink::text())
        .on_layout(move |b: &Bounds<Points>| {
            let w = b.size.width.0;
            if w > 0.0 && (store.window_width.get_untracked() - w).abs() > 1.0 {
                store.window_width.set(w);
            }
        })
        .child(desktop::bar(store))
        .child(divider_h())
        .child(
            view()
                .relative()
                .flex()
                .flex_row()
                .flex_1()
                .min_h(px(0.0))
                .child(when(move || !store.settings_open.get(), workspace))
                .child(when(move || store.settings_open.get(), settings))
                .child(when(
                    move || store.desktop.menu.get(),
                    move || desktop::menu(store),
                ))
                .child(overlay(
                    store,
                    move || store.desktop.delegation.get(),
                    desktop::delegation::render,
                ))
                .child(overlay(
                    store,
                    move || store.palette_open.get(),
                    palette_overlay,
                ))
                .child(overlay(
                    store,
                    move || store.mount_picker_open.get(),
                    mount_picker_overlay,
                ))
                .child(overlay(
                    store,
                    move || store.open_prompt.get().is_some(),
                    open_prompt_modal,
                ))
                .child(overlay(
                    store,
                    move || store.confirm_quit.get(),
                    confirm_quit_modal,
                ))
                .child(overlay(
                    store,
                    move || store.quitting.get() || !store.stop_failures.with(Vec::is_empty),
                    shutdown_status,
                )),
        )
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
        .rounded(px(12.0))
        .p(px(20.0))
        .gap(px(16.0))
        .border_color(ink::line_strong())
        .shadow(components::floating())
        .child(
            column()
                .gap(px(4.0))
                .child(caption("Open project"))
                .child(components::title(move || {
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
                                LaunchMode::Fresh => "Keeps project history",
                                LaunchMode::Ephemeral => "Discarded on exit",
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
                    "Open",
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

fn shutdown_status(store: Store) -> View {
    let content = card()
        .w(px(430.0))
        .p(px(20.0))
        .gap(px(16.0))
        .child(components::title(move || {
            if store.stop_failures.with(Vec::is_empty) { "Stopping Alan…" }
            else { "Shutdown could not be verified" }
        }))
        .child(body(move || {
            if store.stop_failures.with(Vec::is_empty) {
                "Waiting for hosts and mounts to finish.".to_string()
            } else {
                let details = store.stop_failures.with(|rows| rows.join("\n"));
                format!("{details}\nCheck saved work before resuming. Delivery or checkpoints may be incomplete.")
            }
        }))
        .child(when(move || !store.stop_failures.with(Vec::is_empty)
            && (!store.quitting.get() || !store.shutdown_pending()), move || {
            button(move || if store.quitting.get() {"Quit Alan"} else {"Dismiss"},Tone::Danger,move || {
                store.stop_failures.set(Vec::new());
                store.finish_shutdown();
            })
        }));
    centered_layer(backdrop_view(), content)
}

fn confirm_quit_modal(store: Store) -> View {
    let dialog = use_part::<DialogParts>(ids::CONFIRM_QUIT);
    let mut sheet = card()
        .w(px(430.0))
        .rounded(px(12.0))
        .p(px(20.0))
        .gap(px(16.0))
        .border_color(ink::line_strong())
        .shadow(components::floating())
        .child(components::title(move || {
            if store.stop_target.get().is_some() {
                "Stop this host?"
            } else {
                "Quit Alan?"
            }
        }))
        .child(body(move || store.stop_summary()))
        .child(divider_h())
        .child(
            row()
                .gap(px(8.0))
                .child(view().flex_1())
                .child(button("Keep Running", Tone::Quiet, move || {
                    store.cancel_shutdown();
                }))
                .child(button_sized(
                    move || {
                        if store.stop_target.get().is_some() {
                            "Stop host"
                        } else {
                            "Stop & Quit"
                        }
                    },
                    Tone::Danger,
                    BtnSize::Md,
                    move || store.confirm_shutdown(),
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
                store.cancel_shutdown();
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
/// `yield_inspect` -> `StageTab::Conversation` -> interrupt running agent.
pub(crate) fn handle_escape(store: Store) {
    if store.desktop.menu.get_untracked() {
        store.desktop.menu.set(false);
        return;
    }

    if let Some(layers) = use_layer_stack()
        && layers.dismiss_top(LayerDismissReason::EscapeKey).is_some()
    {
        return;
    }
    if store.desktop.delegation.get_untracked() {
        store.desktop.delegation.set(false);
        return;
    }
    if store.stage_obscured() {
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

/// The single status word shown in the topbar chip.
fn current_status_word(store: Store) -> String {
    if let Some(i) = store.focused() {
        return components::status_word(&i.state_text()).to_string();
    }
    if store.is_starting_selected_project() {
        return "starting".to_string();
    }
    if store.focused_project().is_some() {
        return "idle".to_string();
    }
    String::new()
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
            let Some(answer) = answer_override.filter(|s| !s.trim().is_empty()) else {
                return ActionOutcome::Error(
                    "confirmed yield answer requires explicit non-empty `answer`".into(),
                );
            };
            store.respond(att, answer);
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

    let topbar_status = use_status_parts(
        StatusPartsConfig::new(ids::TOPBAR_STATUS, "Session Status", move || {
            untracked(|| {
                let mut map = base_state(ids::TOPBAR_STATUS);
                map.insert("status".into(), Value::String(current_status_word(store)));
                map
            })
        })
        .section("Stage")
        .text_fn(move || vec![untracked(|| current_status_word(store))]),
    );
    record_parts_handle(topbar_status.handle());

    let home = use_button_parts(
        ButtonPartsConfig::new(ids::STAGE_HOME, "Activity", move || {
            store.go_home();
            Ok(())
        })
        .section("Stage"),
    );
    record_parts_handle(home.handle());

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
        .section("Sidebar"),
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
                if !open {
                    store.cancel_shutdown();
                }
            },
        )
        .section("App"),
    );
    record_parts_handle(dialog.handle());
}

fn shortcuts(store: Store) {
    on_key("alt+[", move |_| store.step(-1));
    on_key("alt+]", move |_| store.step(1));
    on_key("mod+n", move |_| store.desktop.menu.update(|m| *m = !*m));

    on_key("mod+k", move |_| {
        store.mount_picker_open.set(false);
        store.palette_open.update(|open| *open = !*open);
    });
    on_key("mod+e", move |_| store.toggle_rack_bay());
    on_key("mod+shift+e", move |_| store.toggle_sidebar());
    on_key("mod+shift+m", move |_| store.toggle_mount_picker());
    on_key("mod+o", move |_| store.pick_project());
    on_key("mod+0", move |_| store.go_home());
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
    on_key("mod+.", move |_| {
        if !store.stage_obscured() {
            store.interrupt();
        }
    });
    on_key("mod+j", move |_| store.cycle_and_jump_yield());
    on_key("mod+shift+c", move |_| store.copy_attach());
    on_key("mod+shift+l", move |_| store.cycle_theme());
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
                .h(px(40.0))
                .px(px(16.0))
                .bg(ink::warn_wash())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(components::status_dot(8.0, ink::wait))
                .child(
                    small("Needs you")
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
                                        .map(|(idx, len, _)| format!("{} of {}", idx + 1, len))
                                        .unwrap_or_default()
                                })
                                .font_family(MONO)
                                .tabular_nums()
                                .text_size(px(components::ts::CAPTION))
                                .text_color(ink::muted()),
                            )
                            .child(next_btn.clone())
                    }
                }))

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
                    .text_size(px(components::ts::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ink::text())
                    .truncate()
                    .min_w(px(0.0)),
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
                                    box_col = box_col.child(caption(format!("Why: {reason}")));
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
                                                    .bg(ink::card())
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
                                                "This form has several fields. Answer it in the terminal.",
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
