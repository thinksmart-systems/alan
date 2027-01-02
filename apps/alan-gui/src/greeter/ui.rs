//! Fullscreen NSH login greeter UI (`--mode greeter`) speaking `$GREETD_SOCK` (`ADR-0076`).
//!
//! Renders on the exact `#0c0e11` backdrop shared with Plymouth, `alan-comp`, and `Board`,
//! with zero access to `Host Store`, `alan host serve`, `Board`, or `sys-surface-bridge.sock`.

use std::process::ExitCode;
use std::sync::{Arc, Mutex, OnceLock};

use nsh_core::desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes, WindowMode};
use nsh_core::element::desktop::window;
use nsh_core::element::input;
use nsh_core::prelude::*;

use super::state::{AuthPromptKind, GreeterViewState, SecretBuffer};
use super::{CompositorChoice, GREETER_APP_ID, GREETER_BACKDROP_RGB, GreeterConfig, GreeterMode};

static LAUNCH_CONFIG: OnceLock<GreeterConfig> = OnceLock::new();

/// Configure the launch options used by [`GreeterApp`].
pub fn set_launch_config(config: GreeterConfig) {
    let _ = LAUNCH_CONFIG.set(config);
}

fn active_config() -> GreeterConfig {
    LAUNCH_CONFIG.get().cloned().unwrap_or_default()
}

fn greeter_window_attributes() -> WindowAttributes {
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(px(0.0));
    let mut attrs = WindowAttributes::default();
    attrs.title_bar = Some(bar);
    attrs
}

enum WorkerEvent {
    Notice {
        kind: AuthPromptKind,
        message: String,
    },
    Challenge {
        kind: AuthPromptKind,
        message: String,
        responder: std::sync::mpsc::Sender<Option<SecretBuffer>>,
    },
    Started,
    Failed(String),
}

fn color_bg() -> Hsla {
    rgb(GREETER_BACKDROP_RGB).into()
}

fn color_card() -> Hsla {
    rgb(0x14181f).into()
}

fn color_field() -> Hsla {
    rgb(0x0f1218).into()
}

fn color_line() -> Hsla {
    rgb(0x292d35).into()
}

fn color_line_strong() -> Hsla {
    rgb(0x3c414d).into()
}

fn color_text() -> Hsla {
    rgb(0xe7edf3).into()
}

fn color_muted() -> Hsla {
    rgb(0xa3acba).into()
}

fn color_faint() -> Hsla {
    rgb(0x7c8594).into()
}

fn color_accent() -> Hsla {
    rgb(0x97baff).into()
}

fn color_action() -> Hsla {
    rgb(0x194caf).into()
}

fn color_danger() -> Hsla {
    rgb(0xf87171).into()
}

fn color_danger_wash() -> Hsla {
    rgba(0xef444424).into()
}

/// Centered geometric Alan emblem matching Plymouth and the `ext-session-lock-v1` lock screen.
fn alan_emblem(busy: Signal<bool>, has_error: Signal<bool>) -> View {
    let ring = move || {
        if has_error.get() {
            color_danger()
        } else if busy.get() {
            color_accent()
        } else {
            color_line_strong()
        }
    };
    view().flex_shrink_0().child(
        canvas(move || {
            Painter::new()
                .line_cap(nsh_core::canvas::LineCap::Round)
                .line_join(nsh_core::canvas::LineJoin::Round)
                .stroke_color(ring())
                .line_width(2.0)
                .stroke_svg("M 36 4 A 32 32 0 1 0 36 68 A 32 32 0 1 0 36 4 Z")
                .stroke_color(color_text())
                .line_width(3.0)
                .stroke_svg("M 36 18 L 22 52 M 36 18 L 50 52 M 26.5 41 L 45.5 41")
        })
        .w(px(72.0))
        .h(px(72.0)),
    )
}

#[cfg(unix)]
fn spawn_greetd_auth(
    config: GreeterConfig,
    username: String,
    initial_secret: SecretBuffer,
    compositor: CompositorChoice,
    ui_tx: tokio::sync::mpsc::UnboundedSender<WorkerEvent>,
) {
    let err_tx = ui_tx.clone();
    if let Err(err) = std::thread::Builder::new()
        .name("alan-greeter-ipc".to_string())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                let _ = ui_tx.send(WorkerEvent::Failed(
                    "Unable to initialize authentication runtime".to_string(),
                ));
                return;
            };
            rt.block_on(async move {
                let mut client = match super::greetd::GreetdClient::connect_env().await {
                    Ok(c) => c,
                    Err(err) => {
                        let _ = ui_tx.send(WorkerEvent::Failed(err.to_string()));
                        return;
                    }
                };
                let mut initial = Some(initial_secret);
                let cmd = config.session_command(compositor);
                let env = config.session_env(compositor);
                let result = client
                    .authenticate_and_start(
                        &username,
                        cmd,
                        env,
                        |kind, msg| {
                            let _ = ui_tx.send(WorkerEvent::Notice {
                                kind: kind.into(),
                                message: msg.to_string(),
                            });
                        },
                        |kind, msg| {
                            if let Some(secret) = initial.take()
                                && kind == super::greetd::GreetdAuthMessageType::Secret
                                && !secret.is_empty()
                            {
                                return Some(secret);
                            }
                            let (reply_tx, reply_rx) = std::sync::mpsc::channel();
                            if ui_tx
                                .send(WorkerEvent::Challenge {
                                    kind: kind.into(),
                                    message: msg.to_string(),
                                    responder: reply_tx,
                                })
                                .is_err()
                            {
                                return None;
                            }
                            reply_rx.recv().ok().flatten()
                        },
                    )
                    .await;
                match result {
                    Ok(()) => {
                        let _ = ui_tx.send(WorkerEvent::Started);
                    }
                    Err(err) => {
                        let _ = ui_tx.send(WorkerEvent::Failed(err.to_string()));
                    }
                }
            });
        })
    {
        let _ = err_tx.send(WorkerEvent::Failed(format!(
            "Unable to start authentication worker: {err}"
        )));
    }
}

#[cfg(not(unix))]
fn spawn_greetd_auth(
    _config: GreeterConfig,
    _username: String,
    mut initial_secret: SecretBuffer,
    _compositor: CompositorChoice,
    ui_tx: tokio::sync::mpsc::UnboundedSender<WorkerEvent>,
) {
    initial_secret.clear();
    let _ = ui_tx.send(WorkerEvent::Failed(
        "greetd IPC is only available on Unix".to_string(),
    ));
}

/// Root NSH component for `alan-greeter --mode greeter`.
#[component]
pub fn GreeterApp() -> impl IntoElement {
    let config = active_config();
    let default_comp = config.default_compositor;
    let initial_state = GreeterViewState::new(GreeterMode::Greeter, default_comp, "");

    let state = Arc::new(Mutex::new(initial_state));
    let pending_responder: Arc<Mutex<Option<std::sync::mpsc::Sender<Option<SecretBuffer>>>>> =
        Arc::new(Mutex::new(None));

    let opened = signal(true);
    let username = signal(String::new());
    let secret_field = signal(String::new());
    let busy = signal(false);
    let challenge_active = signal(false);
    let has_error = signal(false);
    let error_text = signal(String::new());
    let status_text = signal(String::new());
    let prompt_label = signal("Password".to_string());
    let prompt_masked = signal(true);
    let compositor = signal(default_comp);

    let (ui_tx, mut ui_rx) = tokio::sync::mpsc::unbounded_channel::<WorkerEvent>();

    // Drain worker events onto reactive NSH signals.
    {
        let st_rx = Arc::clone(&state);
        let resp_rx = Arc::clone(&pending_responder);
        Owner::detached().run(move || {
            drop(spawn(async move {
                while let Some(ev) = ui_rx.recv().await {
                    match ev {
                        WorkerEvent::Notice { kind, message } => {
                            let mut g = st_rx.lock().unwrap_or_else(|e| e.into_inner());
                            g.apply_auth_prompt(kind, message.clone());
                            if kind == AuthPromptKind::Error {
                                has_error.set(true);
                                error_text.set(message);
                            } else {
                                status_text.set(message);
                            }
                        }
                        WorkerEvent::Challenge {
                            kind,
                            message,
                            responder,
                        } => {
                            let mut g = st_rx.lock().unwrap_or_else(|e| e.into_inner());
                            g.apply_auth_prompt(kind, message.clone());
                            *resp_rx.lock().unwrap_or_else(|e| e.into_inner()) = Some(responder);
                            secret_field.set(String::new());
                            prompt_label.set(if message.trim().is_empty() {
                                "Response".to_string()
                            } else {
                                message
                            });
                            prompt_masked.set(kind == AuthPromptKind::Secret);
                            challenge_active.set(true);
                            busy.set(false);
                            status_text.set(String::new());
                        }
                        WorkerEvent::Started => {
                            let mut g = st_rx.lock().unwrap_or_else(|e| e.into_inner());
                            g.apply_success();
                            secret_field.set(String::new());
                            challenge_active.set(false);
                            busy.set(false);
                            has_error.set(false);
                            error_text.set(String::new());
                            status_text.set("Starting session…".to_string());
                            opened.set(false);
                            nsh_core::element::desktop::quit();
                        }
                        WorkerEvent::Failed(err) => {
                            let mut g = st_rx.lock().unwrap_or_else(|e| e.into_inner());
                            g.apply_failure(err.clone());
                            resp_rx.lock().unwrap_or_else(|e| e.into_inner()).take();
                            secret_field.set(String::new());
                            prompt_label.set("Password".to_string());
                            prompt_masked.set(true);
                            challenge_active.set(false);
                            busy.set(false);
                            has_error.set(true);
                            error_text.set(err);
                            status_text.set(String::new());
                        }
                    }
                }
            }));
        });
    }

    let submit_action = {
        let cfg = config;
        let st_sub = Arc::clone(&state);
        let resp_sub = Arc::clone(&pending_responder);
        let tx_sub = ui_tx;
        move || {
            let active_responder = resp_sub.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(responder) = active_responder {
                let mut raw = secret_field.get_untracked();
                secret_field.set(String::new());
                let secret = SecretBuffer::from_str_secret(&raw);
                let zeros = "\0".repeat(raw.len());
                raw.replace_range(.., &zeros);
                raw.clear();
                {
                    let mut g = st_sub.lock().unwrap_or_else(|e| e.into_inner());
                    g.busy = true;
                    g.error = None;
                }
                challenge_active.set(false);
                busy.set(true);
                has_error.set(false);
                error_text.set(String::new());
                status_text.set("Signing in…".to_string());
                let _ = responder.send(Some(secret));
                return;
            }

            let user_val = username.get_untracked();
            let mut raw_secret = secret_field.get_untracked();
            secret_field.set(String::new());

            let submit = {
                let mut g = st_sub.lock().unwrap_or_else(|e| e.into_inner());
                g.set_username(user_val);
                g.replace_secret(&raw_secret);
                let zeros = "\0".repeat(raw_secret.len());
                raw_secret.replace_range(.., &zeros);
                raw_secret.clear();
                g.compositor = compositor.get_untracked();
                g.begin_submit()
            };
            match submit {
                Ok(payload) => {
                    busy.set(true);
                    has_error.set(false);
                    error_text.set(String::new());
                    status_text.set("Signing in…".to_string());
                    spawn_greetd_auth(
                        cfg.clone(),
                        payload.username,
                        payload.secret,
                        payload.compositor,
                        tx_sub.clone(),
                    );
                }
                Err(msg) => {
                    has_error.set(true);
                    error_text.set(msg.to_string());
                }
            }
        }
    };

    window()
        .id("alan-greeter")
        .open(opened)
        .title("Alan")
        .attributes(greeter_window_attributes())
        .default_size(size(px(1280.0), px(800.0)))
        .default_mode(WindowMode::FullScreen)
        .content(move || {
            set_color_scheme(Appearance::Dark);
            let on_submit_btn = submit_action.clone();
            let on_submit_user = submit_action.clone();
            let on_submit_pw = submit_action.clone();

            view()
                .w_full()
                .h_full()
                .bg(color_bg())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(20.0))
                .child(alan_emblem(busy, has_error))
                .child(
                    text("Alan")
                        .text_size(px(20.0))
                        .line_height(px(26.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color_text()),
                )
                .child(
                    view()
                        .w(px(320.0))
                        .p(px(20.0))
                        .rounded(px(10.0))
                        .bg(color_card())
                        .border_1()
                        .border_color(color_line())
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .child(
                            view()
                                .w_full()
                                .h(px(36.0))
                                .px(px(10.0))
                                .rounded(px(6.0))
                                .bg(color_field())
                                .border_1()
                                .border_color(color_line_strong())
                                .flex()
                                .items_center()
                                .child(
                                    input()
                                        .w_full()
                                        .text_size(px(13.0))
                                        .text_color(color_text())
                                        .placeholder("Username")
                                        .placeholder_color(color_faint())
                                        .caret_color(color_accent())
                                        .auto_focus(true)
                                        .auto_correct(false)
                                        .auto_capitalize(AutoCapitalize::None)
                                        .disabled(move || busy.get() || challenge_active.get())
                                        .value(move || username.get())
                                        .on_change(move |v: &str| {
                                            username.set(v.to_string());
                                            if has_error.get_untracked() {
                                                has_error.set(false);
                                                error_text.set(String::new());
                                            }
                                        })
                                        .on_submit(move |_: &str| {
                                            if !secret_field.get_untracked().is_empty() {
                                                on_submit_user();
                                            }
                                        }),
                                ),
                        )
                        .child(
                            view()
                                .w_full()
                                .h(px(36.0))
                                .px(px(10.0))
                                .rounded(px(6.0))
                                .bg(color_field())
                                .border_1()
                                .border_color(move || {
                                    if has_error.get() {
                                        color_danger()
                                    } else {
                                        color_line_strong()
                                    }
                                })
                                .flex()
                                .items_center()
                                .child(
                                    input()
                                        .w_full()
                                        .text_size(px(13.0))
                                        .text_color(color_text())
                                        .placeholder(move || prompt_label.get())
                                        .placeholder_color(color_faint())
                                        .caret_color(color_accent())
                                        .masked(move || prompt_masked.get())
                                        .auto_correct(false)
                                        .auto_capitalize(AutoCapitalize::None)
                                        .disabled(move || busy.get())
                                        .value(move || secret_field.get())
                                        .on_change(move |v: &str| {
                                            secret_field.set(v.to_string());
                                        })
                                        .on_submit(move |_: &str| {
                                            on_submit_pw();
                                        }),
                                ),
                        )
                        .child(when(
                            move || has_error.get(),
                            move || {
                                view()
                                    .w_full()
                                    .px(px(10.0))
                                    .py(px(8.0))
                                    .rounded(px(6.0))
                                    .bg(color_danger_wash())
                                    .child(
                                        text(move || error_text.get())
                                            .text_size(px(12.0))
                                            .line_height(px(16.0))
                                            .text_color(color_danger()),
                                    )
                            },
                        ))
                        .child(when(
                            move || !status_text.get().is_empty() && !has_error.get(),
                            move || {
                                text(move || status_text.get())
                                    .text_size(px(12.0))
                                    .line_height(px(16.0))
                                    .text_color(color_muted())
                            },
                        ))
                        .child(
                            view()
                                .w_full()
                                .h(px(36.0))
                                .rounded(px(6.0))
                                .bg(color_action())
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_press(move || {
                                    if !busy.get_untracked() {
                                        on_submit_btn();
                                    }
                                })
                                .child(
                                    text(move || {
                                        if busy.get() {
                                            "Signing in…"
                                        } else {
                                            "Sign in"
                                        }
                                    })
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(color_text()),
                                ),
                        ),
                )
                // Discreet compositor session toggle (`alan-comp` default / `niri` fallback).
                .child(
                    view()
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .on_press(move || {
                            if !busy.get_untracked() {
                                compositor.set(compositor.get_untracked().toggled());
                            }
                        })
                        .child(
                            text(move || format!("Session: {}", compositor.get().label()))
                                .text_size(px(11.0))
                                .text_color(color_faint()),
                        ),
                )
        })
}

/// Launch the fullscreen NSH greeter application on Linux or macOS.
pub fn launch_greeter(config: GreeterConfig) -> ExitCode {
    set_launch_config(config);

    #[cfg(target_os = "linux")]
    {
        use nsh_platform_linux as platform;
        let code = platform::run_app(
            platform::AppSource::Rust(platform::Root::of::<GreeterApp>().app_id(GREETER_APP_ID)),
            platform::AppOptions {
                title: "Alan".to_owned(),
                app_id: GREETER_APP_ID.to_owned(),
                size: (1280, 800),
                appearance: Appearance::Dark,
                ..Default::default()
            },
        );
        ExitCode::from(code.get())
    }

    #[cfg(target_os = "macos")]
    {
        use nsh_platform_macos as platform;
        platform::run_app(
            platform::AppSource::Rust(platform::Root::of::<GreeterApp>().app_id(GREETER_APP_ID)),
            platform::AppOptions {
                title: "Alan".to_owned(),
                app_id: GREETER_APP_ID.to_owned(),
                size: (1280, 800),
                ..Default::default()
            },
        )
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        tracing::error!("alan-greeter UI is supported on Linux and macOS only");
        ExitCode::FAILURE
    }
}
