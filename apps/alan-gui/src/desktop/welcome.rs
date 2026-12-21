//! First-run Welcome tile. The CLI owns credentials, discovery and the default role.
use super::{Id, Store, Target};
use crate::{
    cli_bridge::{load_routing_sync, run_alan_sync},
    components::*,
    host_runner::resolve_alan_bin,
    state::SettingsTab,
};
use alan_agent_protocol::{UiModelChoice, UiProfileModelCatalog};
use nsh_core::{
    element::{cleanup, input},
    prelude::*,
};
use std::{
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const PROVIDERS: [(&str, &str, &str); 2] = [
    ("ChatGPT", "chatgpt", "chatgpt-main"),
    ("OpenRouter", "openrouter", "openrouter-main"),
];

fn sign_in(provider: &str, profile: &str, cancel: &AtomicBool) -> std::io::Result<bool> {
    let mut child = Command::new(resolve_alan_bin().ok_or(std::io::ErrorKind::NotFound)?)
        .args(["login", provider, "--profile", profile, "--no-default"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.success());
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            child.wait()?;
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn suggestion(catalog: &UiProfileModelCatalog, configured: bool) -> Option<UiModelChoice> {
    catalog
        .models
        .first()
        .filter(|_| !configured && (catalog.provider == "chatgpt" || catalog.models.len() == 1))
        .cloned()
}

fn fetch(profile: &str) -> Option<UiProfileModelCatalog> {
    let raw = run_alan_sync(&["account", "models", profile]).ok()?;
    let catalog: UiProfileModelCatalog = serde_json::from_str(&raw).ok()?;
    (catalog.profile == profile && !catalog.models.is_empty()).then_some(catalog)
}

pub(super) fn supports(store: Store, id: &str) -> bool {
    store.routing.with_untracked(|r| {
        r.as_ref().is_some_and(|r| {
            r.accounts.iter().any(|line| {
                let mut cells = line.split(" | ");
                cells.next() == Some(id)
                    && matches!(
                        cells.next(),
                        Some("provider=chatgpt" | "provider=openrouter")
                    )
            })
        })
    })
}

impl Store {
    pub(crate) fn default_pool(&self) -> bool {
        self.routing.with(|r| {
            r.as_ref()
                .is_some_and(|r| r.roles.iter().any(|s| s.starts_with("default: pools/")))
        })
    }

    pub(super) fn finish_welcome(&self) {
        let Some(id) = self.desktop.board.with_untracked(|b| {
            b.tiles
                .iter()
                .find(|t| t.target == Target::Welcome)
                .map(|t| t.id)
        }) else {
            return;
        };
        if self
            .desktop
            .board
            .with_untracked(|b| b.visible().any(|t| t.id != id))
        {
            self.dismiss(id, true);
        } else {
            self.desktop.board.update(|b| b.dismiss(id, true));
            self.new_unbound_view();
        }
    }
}

pub(super) fn render(store: Store, id: Id) -> View {
    let choice = signal(None::<(String, bool)>);
    let width = move || {
        store
            .desktop
            .board
            .with(|b| b.tile(id).map_or(0., |t| b.width(t) - 10.))
    };
    let wide = move || width() >= 750.;
    let plate = move || (width() * 0.305).min(345.);
    row()
        .flex_1()
        .min_h(px(0.))
        .gap(px(0.))
        .items_center()
        .child(when(wide, move || {
            column()
                .h_full()
                .w(move || px(width() * 0.41))
                .bg(hex(0x002fa7))
                .items_center()
                .justify_center()
                .child(
                    super::blank::engraving(|| hex(0xfffef9))
                        .w(move || px(plate()))
                        .h(move || px(plate() * 1.248)),
                )
        }))
        .child(
            column()
                .flex_1()
                .h_full()
                .min_w(px(0.))
                .px(move || px(if wide() { 36. } else { 22. }))
                .items_center()
                .justify_center()
                .child(
                    column()
                        .w_full()
                        .max_w(px(422.))
                        .gap(px(0.))
                        .child(when(
                            move || !wide() && choice.with(Option::is_none),
                            || super::blank::rabbit().w(px(78.)).h(px(97.)).mb(px(14.)),
                        ))
                        .child(dynamic(move || {
                            if let Some((k, login)) = choice.get() {
                                column()
                                    .gap(px(20.))
                                    .child(heading("Choose a model", width))
                                    .child(discover(store, choice, k, login))
                            } else {
                                accounts(store, choice, width)
                            }
                        })),
                ),
        )
}

fn heading(label: &'static str, width: impl Fn() -> f32 + Copy + 'static) -> impl IntoElement {
    body(label)
        .text_size(move || px(if width() >= 960. { 36. } else { 29. }))
        .line_height(px(43.))
        .letter_spacing(px(-1.05))
        .font_weight(FontWeight(585))
}

fn accounts(
    store: Store,
    choice: Signal<Option<(String, bool)>>,
    width: impl Fn() -> f32 + Copy + 'static,
) -> View {
    let ready = store.default_profile().is_some() || store.default_pool();
    let mut page = column()
        .gap(px(0.))
        .child(heading("Welcome to Alan", width));
    if store.routing.with(Option::is_none) {
        return page.child(small("Checking accounts…"));
    }
    if ready {
        let current = store
            .routing
            .with(|r| draft_model(&r.as_ref()?.roles))
            .map(|(m, _)| model_name(&m))
            .unwrap_or_else(|| "your current setup".into());
        page = page.child(
            body(format!("New chats use {current}."))
                .text_color(ink::muted)
                .mt(px(6.))
                .truncate(),
        );
    } else {
        page = page.child(
            body("Connect an AI account to start chatting.")
                .text_color(ink::muted)
                .mt(px(6.)),
        );
    }
    let mut options = column().gap(px(0.)).w_full();
    let mut rows = 1;
    for (name, provider, id) in PROVIDERS {
        let matches: Vec<_> = store.routing.with(|r| {
            r.iter()
                .flat_map(|r| &r.accounts)
                .filter(|row| {
                    row.split(" | ")
                        .any(|cell| cell == format!("provider={provider}"))
                        && row.split(" | ").any(|cell| cell == "credential=configured")
                })
                .filter_map(|row| row.split(" | ").next())
                .map(str::to_owned)
                .collect()
        });
        let multiple = matches.len() > 1;
        for existing in if matches.is_empty() {
            vec![None]
        } else {
            matches.into_iter().map(Some).collect()
        } {
            let label = if let Some(k) = &existing {
                if multiple {
                    format!("{name} · {k}")
                } else {
                    format!("Use {name}")
                }
            } else {
                format!("Sign in with {name}")
            };
            let detail = if existing.is_some() {
                "Choose from available models"
            } else if provider == "chatgpt" {
                "Use your ChatGPT plan"
            } else {
                "Choose across model providers"
            };
            options = options.child(account_row(label, detail, move || {
                choice.set(Some((
                    existing.clone().unwrap_or_else(|| id.into()),
                    existing.is_none(),
                )))
            }));
            rows += 1;
        }
    }
    options = options
        .child(account_row(
            "More options".into(),
            "API key, Vertex AI or a local model",
            move || store.open_settings_tab(SettingsTab::Routing),
        ))
        .child(divider_h());
    page = page.child(
        scroll()
            .mt(px(28.))
            .h(px((rows.min(4) * 65 + 1) as f32))
            .child(options),
    );
    if ready {
        page = page.child(
            row()
                .mt(px(22.))
                .child(button("Continue", Tone::Primary, move || {
                    store.finish_welcome()
                })),
        );
    }
    page
}

fn account_row(label: String, detail: &'static str, action: impl Fn() + 'static) -> View {
    column().gap(px(0.)).child(divider_h()).child(
        row()
            .h(px(64.))
            .gap(px(12.))
            .px(px(8.))
            .cursor_pointer()
            .hover(|s| s.bg(ink::hover()))
            .child(
                column()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(3.))
                    .child(
                        body(label)
                            .text_size(px(15.))
                            .font_weight(FontWeight::MEDIUM)
                            .truncate(),
                    )
                    .child(small(detail).truncate()),
            )
            .child(accent_glyph("M4 12h16m-7-7 7 7-7 7"))
            .on_press(action),
    )
}

fn discover(
    store: Store,
    choice: Signal<Option<(String, bool)>>,
    profile: String,
    login: bool,
) -> View {
    let catalog = signal(None::<UiProfileModelCatalog>);
    let message = signal(if login {
        "Continue in your browser…"
    } else {
        "Checking available models…"
    });
    let failed = signal(false);
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = stop.clone();
    cleanup(move || cancel.store(true, Ordering::Relaxed));
    let target = profile.clone();
    drop(spawn(async move {
        if login {
            let Some((_, provider, _)) = PROVIDERS.iter().find(|(_, _, id)| *id == target) else {
                return;
            };
            let id = target.clone();
            if !matches!(
                blocking(move || sign_in(provider, &id, &stop)).await,
                Ok(Ok(true))
            ) {
                message.set("Sign-in was canceled or could not finish.");
                failed.set(true);
                return;
            }
            message.set("Checking available models…");
        }
        match blocking(move || fetch(&target)).await {
            Ok(Some(models)) => catalog.set(Some(models)),
            _ => {
                message.set("Couldn’t load models. Go back to retry or sign in again.");
                failed.set(true);
            }
        }
    }));
    column()
        .w_full()
        .items_center()
        .gap(px(9.))
        .child(dynamic(move || {
            if let Some(data) = catalog.get() {
                return picker(store, choice, data);
            }
            let mut controls = row().child(button(
                if failed.get() { "Back" } else { "Cancel" },
                Tone::Quiet,
                move || {
                    choice.set(None);
                    store.refresh_routing()
                },
            ));
            if failed.get()
                && let Some((_, _, default_id)) = PROVIDERS.iter().find(|(_, _, p)| *p == profile)
            {
                controls = controls.child(button("Sign in again", Tone::Plain, move || {
                    choice.set(Some(((*default_id).into(), true)))
                }));
            }
            column()
                .items_center()
                .gap(px(12.))
                .child(body(move || message.get()))
                .child(controls)
        }))
}

fn picker(
    store: Store,
    choice: Signal<Option<(String, bool)>>,
    catalog: UiProfileModelCatalog,
) -> View {
    let query = signal(String::new());
    let selected = signal(suggestion(
        &catalog,
        store.default_profile().is_some() || store.default_pool(),
    ));
    let id = catalog.profile;
    let efforts = signal(None::<alan_agent_protocol::ReasoningEffort>);
    let saving = signal(false);
    let name = if catalog.provider == "chatgpt" {
        "ChatGPT"
    } else {
        "OpenRouter"
    };
    let models = catalog.models;
    column().w_full().gap(px(10.)).child(dynamic(move || {
        if saving.get() {
            return column().child(small("Saving default…"));
        }
        if let Some(m) = selected.get() {
            let mut form = column()
                .gap(px(10.))
                .child(small(format!("{name} · Default for new chats")))
                .child(divider_h())
                .child(
                    row()
                        .gap(px(6.))
                        .child(
                            body(if name == "ChatGPT" {
                                model_name(&m.model)
                            } else {
                                m.model.clone()
                            })
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(15.))
                            .flex_1()
                            .min_w(px(0.))
                            .truncate(),
                        )
                        .child(button("Change model", Tone::Quiet, move || {
                            selected.set(None)
                        })),
                )
                .child(divider_h());
            if !m.supported_reasoning_efforts.is_empty() {
                let mut levels = row().flex_wrap().gap(px(3.));
                for e in
                    std::iter::once(None).chain(m.supported_reasoning_efforts.into_iter().map(Some))
                {
                    levels = levels.child(button(
                        e.map_or("Default", |v| v.as_str()),
                        if efforts.get() == e {
                            Tone::Plain
                        } else {
                            Tone::Quiet
                        },
                        move || efforts.set(e),
                    ));
                }
                form = form
                    .child(small(match m.default_reasoning_effort {
                        Some(e) => format!("Thinking effort · Default is {e}"),
                        None => "Thinking effort".to_string(),
                    }))
                    .child(levels);
            }
            let model = m.model;
            let profile = id.clone();
            return form.child(
                row()
                    .child(button("Back to accounts", Tone::Quiet, move || {
                        choice.set(None);
                        store.refresh_routing()
                    }))
                    .child(view().flex_1())
                    .child(button("Save & continue", Tone::Primary, move || {
                        let model = model.clone();
                        let profile = profile.clone();
                        let effort = efforts.get_untracked();
                        saving.set(true);
                        crate::state::spawn_detached(async move {
                            let result = blocking(move || {
                                let target = format!("accounts/{profile}/call/{model}");
                                let mut args = vec!["role", "set", "default", &target];
                                if let Some(e) = effort {
                                    args.extend(["--effort", e.as_str()])
                                }
                                run_alan_sync(&args)?;
                                let routing = load_routing_sync()?;
                                anyhow::ensure!(
                                    routing
                                        .connections
                                        .iter()
                                        .any(|l| l.strip_prefix("default_profile: ")
                                            == Some(&profile))
                                        && draft_model(&routing.roles) == Some((model, effort)),
                                    "default not confirmed"
                                );
                                Ok::<_, anyhow::Error>(routing)
                            })
                            .await;
                            if let Ok(Ok(r)) = result {
                                store.routing.set(Some(r));
                                if choice.try_get().is_some() {
                                    store.finish_welcome()
                                }
                                store
                                    .toast
                                    .set(Some(("Default saved for new chats.".into(), true)));
                            } else {
                                store
                                    .toast
                                    .set(Some(("Couldn’t save the default model.".into(), false)));
                            }
                            if saving.try_get().is_some() {
                                saving.set(false)
                            }
                        });
                    })),
            );
        }
        let models = models.clone();
        column()
            .w_full()
            .gap(px(5.))
            .child(
                row()
                    .child(body(name).font_weight(FontWeight::MEDIUM))
                    .child(view().flex_1())
                    .child(small(format!("{} models", models.len()))),
            )
            .child(
                input()
                    .placeholder("Find a model…")
                    .value(query)
                    .on_change(move |s: &str| query.set(s.to_owned()))
                    .h(px(32.))
                    .px(px(8.))
                    .bg(ink::card)
                    .border_1()
                    .border_color(ink::line),
            )
            .child(scroll().h(px(141.)).child(dynamic(move || {
                let search = query.get().trim().to_lowercase();
                let mut rows = column().gap(px(0.));
                let mut count = 0;
                for m in models
                    .iter()
                    .filter(|m| m.model.to_lowercase().contains(&search))
                {
                    let model = m.clone();

                    count += 1;
                    rows = rows.child(
                        row()
                            .h(px(34.))
                            .px(px(8.))
                            .cursor_pointer()
                            .hover(|s| s.bg(ink::hover()))
                            .child(body(m.model.clone()).flex_1().min_w(px(0.)).truncate())
                            .child(accent_glyph("M9 6L15 12L9 18"))
                            .on_press(move || {
                                selected.set(Some(model.clone()));
                                efforts.set(None)
                            }),
                    );
                }
                if count == 0 {
                    rows = rows.child(small("No matching models."))
                }
                rows
            })))
            .child(
                row().child(button("Back to accounts", Tone::Quiet, move || {
                    choice.set(None);
                    store.refresh_routing()
                })),
            )
    }))
}

#[test]
fn first_account_suggests_provider_order_but_never_overrides_a_choice() {
    let mut c:UiProfileModelCatalog=serde_json::from_str(r#"{"profile":"example","provider":"chatgpt","models":[{"model":"visible"},{"model":"other"}]}"#).unwrap();
    assert_eq!(suggestion(&c, false).unwrap().model, "visible");
    assert!(suggestion(&c, true).is_none());
    c.provider = "openrouter".into();
    assert!(suggestion(&c, false).is_none());
    c.models.pop();
    assert_eq!(suggestion(&c, false).unwrap().model, "visible");
    c.models.clear();
    assert!(suggestion(&c, false).is_none());
}

#[test]
fn welcome_is_one_tile_and_leaves_existing_drafts_intact() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        super::install(store);
        (view(), store)
    });
    harness.with_agent(move |_| {
        store.open_tile(Target::Welcome, false);
        store.open_tile(Target::Welcome, false);
        let board = store.desktop.board;
        assert_eq!(board.get().tiles.len(), 1);
        assert_eq!(store.active_target(), Some(Target::Welcome));
        store.close_view(board.get().active.unwrap());
        let draft = board.get().active.unwrap();
        assert!(matches!(store.active_target(), Some(Target::Blank(_))));
        store.desktop.blank_text.update(|m| {
            m.insert(draft, "do not send".into());
        });
        store.open_tile(Target::Welcome, false);
        assert_eq!(board.get().tiles.len(), 2);
        store.close_view(board.get().active.unwrap());
        assert_eq!(board.get().active, Some(draft));
        assert_eq!(store.desktop.blank_text.get()[&draft], "do not send");
    });
}
