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

mod canvas;
pub mod cli_bridge;
pub mod client;
mod components;
mod desk;
pub mod discovery;
mod graph_view;
pub mod host_runner;
mod inspector;
pub mod model;
mod palette;
mod rail;
mod settings;
mod state;
pub mod tactile;
mod tape_view;
pub mod worker;

use components::{
    ALAN_THEME_JSON, BtnSize, DISPLAY, MONO, Tone, body, button, button_sized, caption, card,
    column, divider_h, divider_v, divider_v_short, hexa, ink, kbd, modal_chassis, path, pinstripes,
    row, section, segment, segmented_bar, small, status,
};
use host_runner::{LaunchMode, Posture};
use nsh_core::desktop::{MenuRole, TitleBarOptions, TitleBarStyle, WindowAttributes};
use nsh_core::element::desktop::{
    MenuItem, cancel_quit_request, on_quit_request, set_application_menu, title_bar, window,
};
use nsh_core::prelude::*;
use state::Store;

/// Bundle identifier shared by the desktop launchers.
pub const APP_ID: &str = "systems.thinksmart.alan";

const BAR: f32 = 38.0;

static LAUNCH_ATTACH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
static LAUNCH_OPEN: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
static LAUNCH_STAGE: std::sync::OnceLock<state::StageTab> = std::sync::OnceLock::new();
static LAUNCH_DRAWER: std::sync::OnceLock<state::DrawerTab> = std::sync::OnceLock::new();
static LAUNCH_SETTINGS: std::sync::OnceLock<state::SettingsTab> = std::sync::OnceLock::new();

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

/// Explicit launch-time stage view (`--stage conversation|tape|graph`).
pub fn stage_on_launch(stage: &str) {
    let parsed = match stage.trim().to_ascii_lowercase().as_str() {
        "tape" => state::StageTab::Tape,
        "graph" => state::StageTab::Graph,
        _ => state::StageTab::Conversation,
    };
    let _ = LAUNCH_STAGE.set(parsed);
}

/// Explicit launch-time Namespace drawer tab (`--drawer overview|files`).
pub fn drawer_on_launch(drawer: &str) {
    let parsed = match drawer.trim().to_ascii_lowercase().as_str() {
        "files" => state::DrawerTab::Files,
        _ => state::DrawerTab::Overview,
    };
    let _ = LAUNCH_DRAWER.set(parsed);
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
    set_tokens(nsh_base::tokens_of(Some(ALAN_THEME_JSON)).expect("valid theme"));
    let store = Store::new();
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
    if let Some(stage) = LAUNCH_STAGE.get().copied() {
        store.stage_tab.set(stage);
    }
    if let Some(drawer) = LAUNCH_DRAWER.get().copied() {
        store.drawer_tab.set(drawer);
        store.xray_open.set(true);
    }
    if let Some(tab) = LAUNCH_SETTINGS.get().copied() {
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
        if store.drawer_tab.get() == state::DrawerTab::Files
            && store.xray_open.get()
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
            view()
                .flex()
                .flex_col()
                .flex_1()
                .bg(ink::window())
                .text_color(ink::text())
                .child(title(store))
                .child(divider_h())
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
                                    .child(rail::render(store))
                                    .child(divider_v())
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
                                        move || store.xray_open.get(),
                                        move || {
                                            view()
                                                .flex()
                                                .flex_row()
                                                .h_full()
                                                .child(divider_v())
                                                .child(inspector::render(store))
                                        },
                                    ))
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
                                            .bg(hexa(0x1d1b162e))
                                            .on_press(move || store.palette_open.set(false)),
                                    )
                                    .child(palette::render(store))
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
                .child(divider_h())
                .child(status_line(store))
        })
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
                .bg(hexa(0x1d1b162e))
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
        store.palette_open.update(|open| *open = !*open)
    });
    on_key("mod+o", move |_| store.pick_project());
    on_key("mod+,", move |_| {
        if store.settings_open.get_untracked() {
            store.settings_open.set(false);
        } else {
            store.open_settings();
        }
    });
    on_key("mod+i", move |_| {
        store.xray_open.update(|open| *open = !*open)
    });
    on_key("mod+t", move |_| {
        store.stage_tab.update(|tab| {
            *tab = if *tab == state::StageTab::Tape {
                state::StageTab::Conversation
            } else {
                state::StageTab::Tape
            };
        });
    });
    on_key("mod+g", move |_| {
        store.stage_tab.update(|tab| {
            *tab = if *tab == state::StageTab::Graph {
                state::StageTab::Conversation
            } else {
                state::StageTab::Graph
            };
        });
    });
    on_key("mod+.", move |_| store.interrupt());
    on_key("mod+j", move |_| {
        if let Some(first) = store.attention().first() {
            store.focus.set(Some(first.key.clone()));
        }
    });
    on_key("mod+shift+c", move |_| store.copy_attach());
    on_key("mod+r", move |_| store.scan());
    for n in 1..=9usize {
        on_key(format!("mod+{n}").as_str(), move |_| {
            let key = store
                .instances
                .with_untracked(|list| list.get(n - 1).map(|i| i.key().to_string()));
            if key.is_some() {
                store.focus.set(key);
            }
        });
    }
    on_key("escape", move |_| {
        if store.confirm_quit.get_untracked() {
            store.confirm_quit.set(false);
            cancel_quit_request();
        } else if store.settings_open.get_untracked() {
            store.settings_open.set(false);
        } else if store.open_prompt.get_untracked().is_some() {
            store.open_prompt.set(None);
        } else if store.palette_open.get_untracked() {
            store.palette_open.set(false);
            store.palette_query.set(String::new());
        }
    });
}

/// Subtle Macintosh title bar: 4-line grooved pinstripes either side of a quiet plate.
fn title(store: Store) -> View {
    view()
        .h(px(BAR))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .pl(move || px(title_bar().left.0.max(76.0) + 8.0))
        .pr(px(14.0))
        .bg(ink::window())
        .window_drag(true)
        .child(pinstripes(4))
        .child(
            row()
                .gap(px(8.0))
                .px(px(10.0))
                .child(
                    text("ALAN")
                        .font_family(DISPLAY)
                        .text_size(px(18.0))
                        .text_color(ink::klein()),
                )
                .child(
                    text(move || {
                        if store.settings_open.get() {
                            return "settings & extensions".to_string();
                        }
                        let n = store.instances.with(Vec::len);
                        match n {
                            0 => "alan9 workbench".to_string(),
                            1 => "1 attached".to_string(),
                            n => format!("{n} attached"),
                        }
                    })
                    .font_family(MONO)
                    .text_size(px(11.0))
                    .text_color(ink::muted()),
                ),
        )
        .child(pinstripes(4))
}

fn hint(key: &'static str, label: &'static str) -> View {
    row().gap(px(4.0)).child(kbd(key)).child(caption(label))
}

/// Bottom status line: focus, state, context %, ephemeral receipt, key hints.
fn status_line(store: Store) -> View {
    row()
        .h(px(28.0))
        .px(px(14.0))
        .gap(px(10.0))
        .bg(ink::window())
        .child(status(move || {
            store
                .focused()
                .map(|i| i.state_text())
                .unwrap_or_else(|| "nothing attached".into())
        }))
        .child(when(
            move || store.focused().is_some(),
            || divider_v_short(12.0),
        ))
        .child(
            text(move || {
                store
                    .focused()
                    .map(|i| format!("{} · {}", i.label(), i.agent_path()))
                    .unwrap_or_default()
            })
            .font_family(MONO)
            .text_size(px(11.0))
            .text_color(ink::muted()),
        )
        .child(when(
            move || store.focused().and_then(|i| i.snap.usage).is_some(),
            || divider_v_short(12.0),
        ))
        .child(
            text(move || {
                store
                    .focused()
                    .and_then(|i| i.snap.usage)
                    .map(|u| {
                        let pct = (u.context_tokens * 100)
                            .checked_div(u.context_window)
                            .unwrap_or(0);
                        format!("ctx {pct}% · {}", model::compact_tokens(u.context_tokens))
                    })
                    .unwrap_or_default()
            })
            .font_family(MONO)
            .text_size(px(11.0))
            .text_color(ink::muted()),
        )
        .child(view().flex_1().child(when(
            move || store.toast.get().is_some(),
            move || {
                let note = text(move || {
                    store
                        .toast
                        .get()
                        .map(|(m, ok)| if ok { m } else { format!("! {m}") })
                        .unwrap_or_default()
                })
                .font_family(MONO)
                .text_size(px(11.0))
                .text_color(ink::klein());
                tactile::reveal(
                    view().child(note),
                    0.0,
                    4.0,
                    None,
                    tactile::MESSAGE_MS,
                    false,
                )
            },
        )))
        .child(button_sized(
            move || {
                if store.sound_enabled.get() {
                    "Sound on"
                } else {
                    "Muted"
                }
            },
            Tone::Plain,
            BtnSize::Xs,
            move || store.toggle_sound(),
        ))
        .child(divider_v_short(12.0))
        .child(hint("⌘K", "commands"))
        .child(hint("⌘T", "tape"))
        .child(hint("⌘G", "graph"))
        .child(hint("⌘I", "namespace"))
        .child(hint("⌘.", "stop"))
}
