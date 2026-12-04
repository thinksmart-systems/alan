//! Alan.app: a file-tree-native HITE companion for running `alan` instances.
//!
//! The terminal stays primary. This App lists instances the user started,
//! attaches only on explicit choice, and projects owner files over aP:
//! Needs You decisions, the Root transcript, plan, receipts and X-Ray
//! evidence. Its only writes are the Client-view owner contracts.

mod canvas;
pub mod client;
mod components;
pub mod discovery;
mod inspector;
pub mod model;
mod palette;
mod rail;
mod state;
pub mod worker;

use components::{Tone, button, muted, row};
use nsh_base::theme;
use nsh_core::element::desktop::window;
use nsh_core::prelude::*;
use state::Store;

/// Bundle identifier shared by the desktop launchers.
pub const APP_ID: &str = "systems.thinksmart.alan";

static LAUNCH_ATTACH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Explicit launch-time selection (`alan-gui --attach <runtime-dir>`), the GUI
/// counterpart of `alan attach --runtime-dir`. Never inferred.
pub fn attach_on_launch(runtime_dir: std::path::PathBuf) {
    let _ = LAUNCH_ATTACH.set(runtime_dir);
}

#[native_module("alan/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

/// Mounts the three-zone workbench over live aP projections.
#[component]
pub fn App() -> impl IntoElement {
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

    on_key("mod+k", move |_| {
        store.palette_open.update(|open| *open = !*open)
    });
    on_key("mod+i", move |_| {
        store.xray_open.update(|open| *open = !*open)
    });
    on_key("escape", move |_| {
        if store.palette_open.get_untracked() {
            store.palette_open.set(false);
        }
    });
    // Toasts are receipts, not history: they fade after a few seconds.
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
        .default_size(size(px(1180.0), px(780.0)))
        .content(move || {
            view()
                .flex()
                .flex_col()
                .flex_1()
                .bg(move || theme().background)
                .text_color(move || theme().foreground)
                .child(header(store))
                .child(when(
                    move || store.palette_open.get(),
                    move || {
                        view()
                            .flex()
                            .flex_row()
                            .justify_center()
                            .py_2()
                            .child(palette::render(store))
                    },
                ))
                .child(
                    view()
                        .flex()
                        .flex_row()
                        .flex_1()
                        .min_h(px(0.0))
                        .child(rail::render(store))
                        .child(canvas::render(store))
                        .child(when(
                            move || store.xray_open.get(),
                            move || inspector::render(store),
                        )),
                )
        })
}

fn header(store: Store) -> View {
    row()
        .px_4()
        .py_2()
        .gap(px(12.0))
        .border_b_1()
        .border_color(move || theme().border)
        .child(text("Alan").text_size(px(16.0)))
        .child(muted("HITE companion · aP only · terminal stays primary"))
        .child(view().flex_1().child(muted(move || {
            store
                .toast
                .get()
                .map(|(message, ok)| {
                    if ok {
                        message
                    } else {
                        format!("⚠ {message}")
                    }
                })
                .unwrap_or_default()
        })))
        .child(button("Commands ⌘K", Tone::Plain, move || {
            store.palette_open.update(|open| *open = !*open)
        }))
        .child(button(
            move || {
                if store.xray_open.get() {
                    "Hide X-Ray ⌘I"
                } else {
                    "X-Ray ⌘I"
                }
            },
            Tone::Plain,
            move || store.xray_open.update(|open| *open = !*open),
        ))
}
