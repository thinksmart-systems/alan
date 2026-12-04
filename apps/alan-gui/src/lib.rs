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
pub mod client;
mod components;
mod desk;
pub mod discovery;
mod inspector;
pub mod model;
mod palette;
mod rail;
mod state;
pub mod worker;

use components::{
    ALAN_THEME_JSON, DISPLAY, MONO, caption, hexa, ink, kbd, pinstripes, row, status,
};
use nsh_core::desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes};
use nsh_core::element::desktop::{title_bar, window};
use nsh_core::prelude::*;
use state::Store;

/// Bundle identifier shared by the desktop launchers.
pub const APP_ID: &str = "systems.thinksmart.alan";

const BAR: f32 = 38.0;

static LAUNCH_ATTACH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Explicit launch-time selection (`alan-gui --attach <runtime-dir>`), the GUI
/// counterpart of `alan attach --runtime-dir`. Never inferred.
pub fn attach_on_launch(runtime_dir: std::path::PathBuf) {
    let _ = LAUNCH_ATTACH.set(runtime_dir);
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
                .child(
                    view()
                        .flex()
                        .flex_row()
                        .flex_1()
                        .min_h(px(0.0))
                        .child(rail::render(store))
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
                            move || inspector::render(store),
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
                        )),
                )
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

fn shortcuts(store: Store) {
    on_key("mod+k", move |_| {
        store.palette_open.update(|open| *open = !*open)
    });
    on_key("mod+i", move |_| {
        store.xray_open.update(|open| *open = !*open)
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
        if store.palette_open.get_untracked() {
            store.palette_open.set(false);
            store.palette_query.set(String::new());
        }
    });
}

/// Subtle Macintosh title bar: 4-line pinstripes either side of a quiet plate.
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
        .border_b_1()
        .border_color(ink::line())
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
        .h(px(26.0))
        .px(px(14.0))
        .gap(px(12.0))
        .bg(ink::window())
        .border_t_1()
        .border_color(ink::line())
        .child(status(move || {
            store
                .focused()
                .map(|i| i.state_text())
                .unwrap_or_else(|| "nothing attached".into())
        }))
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
        .child(
            view().flex_1().child(
                text(move || {
                    store
                        .toast
                        .get()
                        .map(|(m, ok)| if ok { m } else { format!("! {m}") })
                        .unwrap_or_default()
                })
                .font_family(MONO)
                .text_size(px(11.0))
                .text_color(ink::klein()),
            ),
        )
        .child(hint("⌘K", "commands"))
        .child(hint("⌘J", "next"))
        .child(hint("⌘I", "x-ray"))
        .child(hint("⌘.", "stop"))
}
