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
pub mod browser;
mod canvas;
mod changes_view;
pub mod cli_bridge;
pub mod client;
pub mod companion;
mod components;
pub mod control_ipc;
mod decision;
mod desktop;
pub mod discovery;
#[cfg(test)]
mod dst_tests;
mod frame_telemetry;
pub mod greeter;
pub mod host_runner;
mod inspector;
mod integrations;
pub use integrations::setup_agents;
pub mod mascot;
pub mod memory;
mod method;
pub use method::requests::methods;
#[doc(hidden)]
pub use method::script::worker as offline_worker;
pub mod model;
mod palette;
pub(crate) mod platform_chrome;
mod prefs;
pub mod quartermaster;
pub mod remote;
pub mod session_restore;
pub mod session_snapshot;
mod settings;
mod shell_controls;
pub mod state;
mod store_cli;
mod store_quota;
pub mod submissions;
pub mod tactile;
mod tape_view;
pub mod update;
pub mod work;
pub mod worker;
pub mod workstation;
mod workstream_form;
#[cfg(test)]
pub(crate) use shell_controls::handle_escape;
pub(crate) use shell_controls::{
    register_confirm_action_control, register_confirm_quit_control, register_open_prompt_control,
    register_yield_and_topbar_controls, shortcuts,
};

use agent_bridge::ids;
use components::*;
use host_runner::{LaunchMode, Posture};
use nsh_core::desktop::{MenuRole, TitleBarOptions, TitleBarStyle, WindowAttributes, WindowMode};
use nsh_core::element::desktop::{MenuItem, on_quit_request, set_application_menu, window};
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::AgentPresencePhase;
use nsh_ui_sdk::{
    AgentChoice, AgentCursorShape, AgentCursorState, AgentCursorStyle, AgentPresenceOverlay,
    DialogParts, format_cursor_caption, use_agent_presence, use_part,
};
use state::{Store, ThemeMode};

/// Bundle identifier shared by the desktop launchers.
pub const APP_ID: &str = "systems.thinksmart.alan";

/// Register AlanOS Linux native components (`"alan/external-window"`) before launching NSH.
#[cfg(target_os = "linux")]
pub fn register_linux_native_components(components: &nsh_platform_linux::Components) {
    desktop::register_linux_native_components(components);
}

const BAR: f32 = 40.0;

static LAUNCH_ATTACH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
static LAUNCH_OPEN: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
static LAUNCH_STAGE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
static LAUNCH_DRAWER_STAGE: std::sync::OnceLock<state::StageTab> = std::sync::OnceLock::new();
static LAUNCH_SETTINGS: std::sync::OnceLock<state::SettingsTab> = std::sync::OnceLock::new();
static LAUNCH_THEME: std::sync::OnceLock<state::ThemeMode> = std::sync::OnceLock::new();
/// Explicit launch-time appearance (`--theme system|light|dark`).
pub fn theme_on_launch(theme: &str) {
    let _ = LAUNCH_THEME.set(state::parse_theme_mode(theme));
}

/// Explicit launch-time Settings Hub tab (`--settings general|workstation|remote|companion|external_clients|routing|accounts|pools`).
pub fn settings_on_launch(tab: &str) {
    let parsed = state::SettingsTab::from_wire(tab).unwrap_or_default();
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

/// Explicit launch-time stage view (`--stage conversation|tape|context|usage|changes`).
pub fn stage_on_launch(stage: &str) {
    let _ = LAUNCH_STAGE.set(stage.into());
}

/// Legacy launch-time Inspector alias (`--drawer context|usage|closed`), mapped onto `StageTab`
/// without overriding an explicit `--stage` selection.
pub fn drawer_on_launch(drawer: &str) {
    let tab = match drawer.trim().to_ascii_lowercase().as_str() {
        "context" | "mnt" | "mounts" => Some(state::StageTab::Context),
        "usage" | "budget" => Some(state::StageTab::Usage),
        _ => None,
    };
    if let Some(tab) = tab {
        let _ = LAUNCH_DRAWER_STAGE.set(tab);
    }
}

#[native_module("alan/native")]
fn native(registry: &mut Registry) {
    registry.assets(assets!());
    registry.register::<App>();
}

fn window_attributes() -> WindowAttributes {
    let chrome = platform_chrome::PlatformChrome::current();
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(px(chrome.bar_height));
    if chrome.leading_inset > 0.0 {
        bar.controls_offset = Some(point(px(14.0), px(12.0)));
    }
    let mut attrs = WindowAttributes::default();
    attrs.title_bar = Some(bar);
    attrs.min_size = Some(Some(size(px(820.0), px(700.0))));
    attrs
}

/// Mount the desktop and the persistent system-level controls.
#[component]
pub fn App() -> impl IntoElement {
    let store = Store::new();
    let saved_prefs = prefs::load();
    store.last_saved_project.set(saved_prefs.last_project_key);
    store.queue_on_return.set(saved_prefs.queue_on_return);
    store.reopen_on_launch.set(saved_prefs.reopen_on_launch);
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
    store.desktop.apply_look(|look| {
        *look = saved_prefs.look;
        look.klein &= initial_theme == ThemeMode::Light;
    });
    if let Some(mode) = saved_prefs
        .default_mode
        .as_deref()
        .and_then(LaunchMode::from_wire)
    {
        store.default_mode.set(mode);
    }
    if let Some(posture) = saved_prefs
        .default_posture
        .as_deref()
        .and_then(Posture::from_wire)
    {
        store.default_posture.set(posture);
    }
    if let Some(policy) = saved_prefs
        .update_policy
        .as_deref()
        .and_then(update::UpdatePolicy::parse)
    {
        store.update.update(|st| st.policy = policy);
    }
    store.companion.update(|c| {
        c.apply_saved_prefs(
            saved_prefs.companion_idle_timeout_secs,
            &saved_prefs.companion_allowlisted_apps,
        );
    });
    store.workstation.update(|w| {
        w.apply_saved_prefs(
            saved_prefs.workstation_placement.as_deref(),
            saved_prefs.workstation_name.as_deref(),
        );
    });
    let initial_dark = initial_theme.resolve(dark());
    components::bind_dark_signal(signal(initial_dark));
    components::set_dark(initial_dark);
    if let Ok(tokens) = nsh_base::tokens_of(Some(&components::theme_json(initial_dark))) {
        set_tokens(tokens);
    }
    effect(move || {
        set_color_scheme(match store.theme.get() {
            ThemeMode::System => Appearance::System,
            ThemeMode::Light => Appearance::Light,
            ThemeMode::Dark => Appearance::Dark,
        });
    });
    desktop::install(store);
    store.start();
    store.start_update_bootstrap();
    store.install_idle_update_monitor();
    store.install_companion_runtime();
    store.install_browser_viewport_poller();
    if let Some(dir) = LAUNCH_ATTACH.get() {
        match discovery::inspect_live(dir) {
            Ok(candidate) => store.attach(candidate),
            Err(err) => store.toast.set(Some((
                format!("{} is not attachable ({err:?})", dir.display()),
                false,
            ))),
        }
    }
    let env = std::env::var("ALAN_GUI_STAGE").ok();
    let stage = LAUNCH_STAGE
        .get()
        .or(env.as_ref())
        .map(|s| s.trim().to_ascii_lowercase());
    let open_diff = matches!(stage.as_deref(), Some("changes" | "diff"));
    if let Some(dir) = LAUNCH_OPEN.get() {
        store.spawn_project_host(
            dir.clone(),
            LaunchMode::Fresh,
            Posture::Governed,
            vec![],
            None,
            open_diff
                .then_some(|s: Store, boot| s.open_tile(crate::desktop::Target::Diff(boot), false)),
        );
    } else if open_diff {
        store.show_diff();
    }
    if let Some(tab) = stage
        .as_deref()
        .and_then(state::StageTab::from_wire)
        .or_else(|| LAUNCH_DRAWER_STAGE.get().copied())
        .or_else(|| {
            std::env::var("ALAN_GUI_DRAWER")
                .ok()
                .as_deref()
                .and_then(state::StageTab::from_wire)
        })
    {
        store.stage_tab.set(tab);
    }
    if let Some(tab) = LAUNCH_SETTINGS.get().copied().or_else(|| {
        std::env::var("ALAN_GUI_SETTINGS")
            .ok()
            .map(|value| state::SettingsTab::from_wire(&value).unwrap_or_default())
    }) {
        store.open_settings_tab(tab);
    }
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
    let _presence = use_agent_presence();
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
        .default_mode(WindowMode::Maximized)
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
            effect(move || {
                let dark_mode = store.theme.get().resolve(dark());
                components::set_dark(dark_mode);
                if let Ok(tokens) = nsh_base::tokens_of(Some(&components::theme_json(dark_mode))) {
                    set_tokens(tokens);
                }
            });
            frame_telemetry::install();
            mascot::install_clock();
            workbench_root(store)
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
        .bg(ink::backdrop)
}

fn palette_overlay(store: Store) -> View {
    let backdrop = if let Some(d) = use_part::<DialogParts>(ids::PALETTE_OPEN) {
        d.bind_backdrop(backdrop_view())
    } else {
        backdrop_view().on_press(move || store.close_palette())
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
    let presence = use_agent_presence();
    column()
        .relative()
        .gap(px(0.))
        .flex_1()
        .bg(ink::window)
        .text_color(ink::text)
        .font_smoothing(nsh_core::FontSmoothing::Antialiased)
        .on_layout(move |b: &Bounds<Points>| {
            let w = b.size.width.0;
            if w > 0.0 && (store.window_width.get_untracked() - w).abs() > 1.0 {
                store.window_width.set(w);
            }
            let h = b.size.height.0;
            if h > 0.0 && (store.window_height.get_untracked() - h).abs() > 1.0 {
                store.window_height.set(h);
            }
        })
        .child(desktop::point::shield(store, desktop::bar(store)))
        .child(
            view()
                .relative()
                .flex()
                .flex_row()
                .flex_1()
                .min_h(px(0.0))
                .child(desktop::render(store))
                .child(desktop::scope::switcher_popover(
                    store,
                    store.desktop.scope,
                    store.desktop.scope_open,
                ))
                .child(each(
                    move || store.desktop.menu.get().into_iter().collect::<Vec<_>>(),
                    |name| *name,
                    move |name, _| desktop::menu(store, name.get()),
                )),
        )
        .child(overlay(
            store,
            move || store.desktop.delegation.get(),
            desktop::delegation::render,
        ))
        .child(overlay(
            store,
            move || store.workstream_form_open.get(),
            workstream_form::render,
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
            session_restore::confirm_quit_modal,
        ))
        .child(overlay(
            store,
            move || store.browser.with(|b| b.open),
            browser::viewport::render_overlay,
        ))
        .child(overlay(
            store,
            move || store.confirm_action.with(|opt| opt.is_some()),
            confirm_action_modal,
        ))
        .child(overlay(
            store,
            move || store.quitting.get() || !store.stop_failures.with(Vec::is_empty),
            shutdown_status,
        ))
        .child(
            AgentPresenceOverlay::new(presence)
                .style(
                    AgentCursorStyle::default()
                        .accent_hex(0x002fa7)
                        .border_width(1.0)
                        .corner_radius(R_MD)
                        .highlight_padding(2.0)
                        .shape(AgentCursorShape::Arrow),
                )
                .render_cursor(move |cursor| {
                    render_agent_cursor(
                        cursor,
                        store.window_width.get_untracked(),
                        store.window_height.get_untracked(),
                    )
                }),
        )
}

fn render_agent_cursor(cursor: &AgentCursorState, window_width: f32, window_height: f32) -> View {
    let accent = cursor
        .actor
        .color_hint
        .as_deref()
        .and_then(|hint| {
            let trimmed = hint.trim();
            let raw = trimmed
                .strip_prefix('#')
                .or_else(|| trimmed.strip_prefix("0x"))
                .or_else(|| trimmed.strip_prefix("0X"))
                .unwrap_or(trimmed);
            (raw.len() == 6 && raw.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| u32::from_str_radix(raw, 16).ok())
                .flatten()
        })
        .map(hex)
        .unwrap_or_else(|| {
            if cursor.actor.id == "agent" {
                ink::accent()
            } else {
                avatar::seed_color(&cursor.actor.id)
            }
        });
    let opacity = match cursor.phase {
        AgentPresencePhase::Acting => 1.0,
        AgentPresencePhase::Hovering => 0.9,
        AgentPresencePhase::Settled => 0.72,
        AgentPresencePhase::Idle => 0.0,
    };
    let arrow = canvas(move || {
        Painter::new()
            .fill_color(accent)
            .stroke_color(ink::card())
            .line_width(1.1)
            .fill_svg("M1 1 L1 12.5 L4.2 9.4 L6.5 13.5 L8.1 12.6 L5.8 8.6 L10.2 8.6 Z")
            .stroke_svg("M1 1 L1 12.5 L4.2 9.4 L6.5 13.5 L8.1 12.6 L5.8 8.6 L10.2 8.6 Z")
    })
    .w(px(12.0))
    .h(px(14.0))
    .pointer_events(PointerEvents::None)
    .focusable(false);
    let caption = format_cursor_caption(cursor);

    if let Some(bounds) = cursor.bounds {
        let pad = 2.0;
        view()
            .absolute()
            .inset_0()
            .pointer_events(PointerEvents::None)
            .focusable(false)
            .child(
                view()
                    .absolute()
                    .left(px((bounds.x - pad).max(0.0)))
                    .top(px((bounds.y - pad).max(0.0)))
                    .w(px((bounds.width + pad * 2.0).max(1.0)))
                    .h(px((bounds.height + pad * 2.0).max(1.0)))
                    .border_1()
                    .border_color(accent)
                    .bg(accent.opacity(0.08))
                    .rounded(px(R_MD))
                    .opacity(opacity)
                    .transition_all()
                    .pointer_events(PointerEvents::None)
                    .focusable(false),
            )
            .child({
                let flip_left =
                    window_width > 0.0 && bounds.x + bounds.width + 240.0 > window_width;
                let flip_above =
                    window_height > 0.0 && bounds.y + bounds.height + 36.0 > window_height;
                let x_inset = if flip_left {
                    (window_width - (bounds.x + bounds.width)).max(12.0)
                } else {
                    (bounds.x + bounds.width - 2.0).max(0.0)
                };
                let y_inset = if flip_above {
                    (window_height - bounds.y + 4.0).max(8.0)
                } else if flip_left {
                    (bounds.y + bounds.height + 4.0).max(0.0)
                } else {
                    (bounds.y + bounds.height - 2.0).max(0.0)
                };
                let pill = view()
                    .bg(accent)
                    .rounded(px(R_MD))
                    .px(px(6.0))
                    .py(px(2.0))
                    .pointer_events(PointerEvents::None)
                    .focusable(false)
                    .child(
                        text(caption)
                            .text_size(px(ts::CAPTION))
                            .text_color(hex(0xffffff))
                            .pointer_events(PointerEvents::None),
                    );
                let badge = row()
                    .absolute()
                    .gap(px(4.0))
                    .opacity(opacity)
                    .transition_all()
                    .pointer_events(PointerEvents::None)
                    .focusable(false);
                let badge = if flip_above {
                    badge.bottom(px(y_inset))
                } else {
                    badge.top(px(y_inset))
                };
                if flip_left {
                    badge.right(px(x_inset)).child(pill).child(arrow)
                } else {
                    badge.left(px(x_inset)).child(arrow).child(pill)
                }
            })
    } else {
        row()
            .absolute()
            .right(px(14.0))
            .bottom(px(54.0))
            .gap(px(6.0))
            .bg(accent)
            .rounded(px(R_MD))
            .px(px(8.0))
            .py(px(4.0))
            .opacity(opacity)
            .transition_all()
            .pointer_events(PointerEvents::None)
            .focusable(false)
            .child(arrow)
            .child(
                text(caption)
                    .text_size(px(ts::CAPTION))
                    .text_color(hex(0xffffff))
                    .pointer_events(PointerEvents::None),
            )
    }
}

fn setup_menu(store: Store) {
    set_application_menu(vec![
        MenuItem::submenu(
            "Alan",
            [
                MenuItem::role(MenuRole::About),
                MenuItem::new("Check for Updates…").on_select(store.workbench_action(move || {
                    store.open_settings_tab(state::SettingsTab::General);
                    store.start_update_check(true);
                })),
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
                    .on_select(store.workbench_action(move || store.pick_project())),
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
                MenuItem::new("Quartermaster")
                    .on_select(store.workbench_action(move || store.open_quartermaster())),
                MenuItem::new("Memory")
                    .on_select(store.workbench_action(move || store.open_memory())),
                MenuItem::separator(),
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
        .rounded(px(R_MD))
        .p(px(20.0))
        .gap(px(16.0))
        .border_color(ink::line_strong)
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
                    .child({
                        let mut bar = segmented_bar();
                        for (label, target) in [
                            ("Standard", LaunchMode::Fresh),
                            ("Ephemeral", LaunchMode::Ephemeral),
                        ] {
                            bar = bar.child(segment(
                                label,
                                move || {
                                    store.open_prompt.get().is_some_and(|(_, m, _)| m == target)
                                },
                                move || {
                                    store.open_prompt.update(|opt| {
                                        if let Some((_, m, _)) = opt {
                                            *m = target;
                                        }
                                    });
                                },
                            ));
                        }
                        bar
                    })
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
            column().gap(px(6.0)).child(small("Approvals")).child(
                row()
                    .gap(px(10.0))
                    .child({
                        let mut bar = segmented_bar();
                        for target in Posture::ALL {
                            bar = bar.child(segment(
                                target.label(),
                                move || {
                                    store.open_prompt.get().is_some_and(|(_, _, p)| p == target)
                                },
                                move || {
                                    store.open_prompt.update(|opt| {
                                        if let Some((_, _, p)) = opt {
                                            *p = target;
                                        }
                                    });
                                },
                            ));
                        }
                        bar
                    })
                    .child(view().flex_1())
                    .child(caption(move || {
                        store
                            .open_prompt
                            .get()
                            .map(|(_, _, p)| p.description().to_string())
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

pub(crate) fn confirm_sheet_modal(
    store: Store,
    dialog_id: &str,
    title_text: impl IntoReactive<SharedString>,
    body_text: impl IntoReactive<SharedString>,
    extra: Option<View>,
    cancel: (&'static str, impl Fn() + 'static),
    confirm: (impl IntoReactive<SharedString>, impl Fn() + 'static),
) -> View {
    let dialog = use_part::<DialogParts>(dialog_id);
    let mut sheet = card()
        .w(px(430.0))
        .rounded(px(R_MD))
        .p(px(20.0))
        .gap(px(16.0))
        .border_color(ink::line_strong)
        .shadow(components::floating())
        .child(components::title(title_text))
        .child(scroll().max_h(px(300.)).child(body(body_text)));
    if let Some(extra_view) = extra {
        sheet = sheet.child(extra_view);
    }
    sheet = sheet.child(divider_h()).child(
        row()
            .gap(px(12.0))
            .child(view().flex_1())
            .child(button(cancel.0, Tone::Quiet, cancel.1))
            .child(button_sized(
                confirm.0,
                Tone::Danger,
                BtnSize::Md,
                confirm.1,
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

fn confirm_action_modal(store: Store) -> View {
    confirm_sheet_modal(
        store,
        ids::CONFIRM_ACTION,
        move || {
            store
                .confirm_action
                .with(|o| o.as_ref().map(|a| a.title.clone()).unwrap_or_default())
        },
        move || {
            store
                .confirm_action
                .with(|o| o.as_ref().map(|a| a.message.clone()).unwrap_or_default())
        },
        None,
        ("Cancel", move || store.cancel_confirm()),
        (
            move || {
                store.confirm_action.with(|o| {
                    o.as_ref()
                        .map(|a| a.confirm_label.clone())
                        .unwrap_or_else(|| "Confirm".into())
                })
            },
            move || store.accept_confirm(),
        ),
    )
}

fn modal_backdrop(store: Store, dialog_parts: Option<DialogParts>, dialog: View) -> View {
    let backdrop = view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .bg(ink::backdrop);
    let backdrop = if let Some(d) = dialog_parts {
        d.bind_backdrop(backdrop)
    } else {
        backdrop.on_press(move || {
            if store.desktop.point.with_untracked(Option::is_some) {
                store.desktop.point.set(None);
                return;
            }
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
