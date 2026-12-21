//! Connections, Routing Accounts, Pools, and Runtime Role Bindings tab
//! backed by `alan connection|account|pool|role list` (zero secrets shown).

use nsh_core::prelude::*;

use crate::components::*;
use crate::state::Store;

use super::custom_endpoint::{self, CustomEndpointForm};
use super::{page_header, page_shell, pill_tag, section_head, status_pill};

pub fn render(store: Store) -> View {
    let custom_form = CustomEndpointForm::new(store.custom_endpoint_form_open);
    let connections = move || {
        store
            .routing
            .get()
            .map(|r| r.connections)
            .unwrap_or_default()
    };
    let profiles = move || {
        connections()
            .into_iter()
            .filter(|l| l.contains('|'))
            .collect::<Vec<_>>()
    };
    let meta = move || {
        connections()
            .into_iter()
            .filter(|l| !l.contains('|'))
            .collect::<Vec<_>>()
    };

    let login = move |name: &'static str, provider: &'static str| {
        button(name, Tone::Plain, move || {
            store.request_confirm(
                format!("Connect {name}?"),
                "Alan will open your browser and set this provider as the default. Your draft will not be sent.",
                "Open browser",
                move || {
                    if store.cli_busy.get_untracked() {
                        store.toast.set(Some(("Alan is busy. Try again shortly.".into(), false)));
                        return;
                    }
                    store.cli_busy.set(true);
                    crate::state::spawn_detached(async move {
                        let login = blocking(move || crate::cli_bridge::run_alan_sync(&["login", provider])).await;
                        store.cli_busy.set(false);
                        if matches!(login, Ok(Ok(_))) {
                            store.refresh_routing();
                            store.toast.set(Some(("Connected. Return to your draft to send.".into(), true)));
                        } else {
                            store.toast.set(Some(("Sign-in unfinished. Retry here. Draft preserved.".into(), false)));
                        }
                    });
                },
            );
        })
    };
    let connections_group = column()
        .gap(px(0.0))
        .child(section_head("Connections", Some("alan connection list")))
        .child(when(
            move || profiles().is_empty() && meta().is_empty(),
            || {
                view()
                    .py(px(14.0))
                    .child(small("No connection profiles configured."))
            },
        ))
        .child(each(
            profiles,
            |line: &String| line.clone(),
            |line, idx| {
                let line_val = line.get();
                column()
                    .gap(px(0.0))
                    .child(when(move || idx.get() > 0, hairline))
                    .child(parsed_profile_row(&line_val))
            },
        ))
        .child(when(
            move || !meta().is_empty(),
            move || {
                column().gap(px(4.0)).pt(px(10.0)).child(hairline()).child(
                    column().gap(px(4.0)).pt(px(8.0)).child(each(
                        meta,
                        |line: &String| line.clone(),
                        |line, _| {
                            let raw = line.get();
                            if let Some((k, v)) = raw.split_once(':') {
                                row()
                                    .items_start()
                                    .gap(px(8.0))
                                    .child(caption(format!("{}:", k.trim())))
                                    .child(
                                        view()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .child(path(v.trim().to_string())),
                                    )
                            } else {
                                view().child(path(raw))
                            }
                        },
                    )),
                )
            },
        ));

    let accounts_group = editorial_list(
        "Accounts & Quotas",
        "alan account list",
        "No routing accounts configured.",
        move || store.routing.get().map(|r| r.accounts).unwrap_or_default(),
    );
    let pools_group = editorial_list(
        "Routing Pools",
        "alan pool list",
        "No routing pools configured.",
        move || store.routing.get().map(|r| r.pools).unwrap_or_default(),
    );
    let roles_group = editorial_list(
        "Runtime Role Bindings",
        "alan role list",
        "No explicit role bindings.",
        move || store.routing.get().map(|r| r.roles).unwrap_or_default(),
    );

    page_shell(
        column()
            .child(page_header(
                "Connections & Routing",
                "Sign in through the Alan CLI. Your task stays in its draft.",
                button_sized("Refresh", Tone::Plain, BtnSize::Xs, move || {
                    store.refresh_routing()
                }),
            ))
            .child(
                row()
                    .child(login("ChatGPT", "chatgpt"))
                    .child(login("OpenRouter", "openrouter"))
                    .child(login("Vertex AI", "vertex"))
                    .child(button("+ Custom Endpoint", Tone::Plain, move || {
                        custom_form.toggle()
                    })),
            )
            .child(when(
                move || custom_form.open.get(),
                move || custom_endpoint::render_card(store, custom_form),
            ))
            .child(when(
                move || store.cli_busy.get(),
                || small("Waiting for Alan…"),
            ))
            .child(connections_group)
            .child(accounts_group)
            .child(pools_group)
            .child(roles_group),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedProfileRow {
    name: String,
    subtitle: String,
    driver: Option<String>,
    is_default: bool,
    cred_state: Option<(&'static str, bool)>,
}

fn parse_profile_row(line: &str) -> ParsedProfileRow {
    let parts: Vec<&str> = line
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let name = parts.first().copied().unwrap_or(line).to_string();
    let mut is_default = false;
    let mut cred_state: Option<(&'static str, bool)> = None;
    let mut driver: Option<String> = None;
    let mut endpoint: Option<&str> = None;
    let mut details = Vec::new();
    for part in parts.iter().skip(1) {
        if *part == "default" {
            is_default = true;
        } else if *part == "credential=configured" {
            cred_state = Some(("configured", true));
        } else if *part == "credential=unset" {
            cred_state = Some(("unset", false));
        } else if *part == "credential=none" {
            cred_state = Some(("no auth", true));
        } else if let Some(v) = part.strip_prefix("driver=") {
            if !v.is_empty() {
                driver = Some(v.to_string());
            }
        } else if let Some(v) = part.strip_prefix("endpoint=") {
            if !v.is_empty() {
                endpoint = Some(v);
            }
        } else {
            details.push(part.strip_prefix("provider=").unwrap_or(part));
        }
    }
    if let Some(ep) = endpoint {
        details.push(ep);
    }
    ParsedProfileRow {
        name,
        subtitle: details.join(" · "),
        driver,
        is_default,
        cred_state,
    }
}

fn parsed_profile_row(line: &str) -> View {
    let parsed = parse_profile_row(line);
    let has_subtitle = !parsed.subtitle.is_empty();
    let driver = parsed.driver;
    let has_driver = driver.is_some();
    let is_default = parsed.is_default;
    let cred_state = parsed.cred_state;

    row()
        .py(px(12.0))
        .gap(px(12.0))
        .child(
            column()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(body(parsed.name).font_weight(FontWeight::MEDIUM))
                .child(when(
                    move || has_subtitle,
                    move || path(parsed.subtitle.clone()),
                )),
        )
        .child(when(
            move || has_driver,
            move || pill_tag(driver.clone().unwrap_or_default(), false),
        ))
        .child(when(move || is_default, || pill_tag("default", true)))
        .child(when(
            move || cred_state.is_some(),
            move || {
                let (label, ok) = cred_state.unwrap_or(("", false));
                status_pill(label, ok)
            },
        ))
}

fn editorial_list(
    title: &'static str,
    cli_hint: &'static str,
    empty: &'static str,
    rows: impl Fn() -> Vec<String> + 'static,
) -> View {
    let rows_rc = std::rc::Rc::new(rows);
    let r_empty = rows_rc.clone();
    let r_each = rows_rc;
    column()
        .gap(px(0.0))
        .child(section_head(title, Some(cli_hint)))
        .child(when(
            move || r_empty().is_empty(),
            move || view().py(px(14.0)).child(small(empty)),
        ))
        .child(each(
            move || r_each(),
            |line: &String| line.clone(),
            |line, idx| {
                let raw = line.get();
                column()
                    .gap(px(0.0))
                    .child(when(move || idx.get() > 0, hairline))
                    .child(plain_or_piped_row(&raw))
            },
        ))
}

fn plain_or_piped_row(line: &str) -> View {
    let parts: Vec<&str> = line
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() >= 2 {
        let primary = parts[0].to_string();
        let detail = parts[1..].join(" · ");
        row().py(px(11.0)).child(
            column()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(body(primary).font_weight(FontWeight::MEDIUM))
                .child(path(detail)),
        )
    } else {
        row().py(px(11.0)).child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .child(mono(line.to_string()).text_size(px(12.0))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_profile_row_with_driver_and_endpoint_metadata() {
        let row = parse_profile_row(
            "ollama | provider=custom | driver=openai_chat | endpoint=http://localhost:11434/v1 | default | credential=none",
        );
        assert_eq!(row.name, "ollama");
        assert_eq!(row.driver.as_deref(), Some("openai_chat"));
        assert_eq!(row.subtitle, "custom · http://localhost:11434/v1");
        assert!(row.is_default);
        assert_eq!(row.cred_state, Some(("no auth", true)));
    }

    #[test]
    fn parses_standard_profile_row_without_driver_or_endpoint() {
        let row = parse_profile_row("work-openai | provider=openai | credential=configured");
        assert_eq!(row.name, "work-openai");
        assert_eq!(row.driver, None);
        assert_eq!(row.subtitle, "openai");
        assert!(!row.is_default);
        assert_eq!(row.cred_state, Some(("configured", true)));
    }
}
