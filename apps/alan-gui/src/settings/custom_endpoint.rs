//! Inline form for adding custom AI endpoints (OpenAI-compatible, Anthropic,
//! Gemini, or local Ollama/vLLM servers) via `alan account add custom`.
//!
//! Security invariant (ADR-0064 / ADR-0051): API keys are kept only in a
//! short-lived local signal while the form is open, piped to the child `alan`
//! process over stdin (`--api-key-stdin`), never placed in CLI argv, never
//! persisted to GUI prefs/files, and cleared immediately on save or close.

use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::components::*;
use crate::state::Store;

const FORBIDDEN_HEADERS: [&str; 5] = [
    "authorization",
    "x-api-key",
    "x-goog-api-key",
    "proxy-authorization",
    "cookie",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CustomProtocol {
    OpenAiChat,
    OpenAiResponses,
    AnthropicMessages,
    GeminiGenerateContent,
}

impl CustomProtocol {
    pub(crate) const ALL: [Self; 4] = [
        Self::OpenAiChat,
        Self::OpenAiResponses,
        Self::AnthropicMessages,
        Self::GeminiGenerateContent,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::OpenAiChat => "OpenAI Chat",
            Self::OpenAiResponses => "OpenAI Responses",
            Self::AnthropicMessages => "Anthropic Messages",
            Self::GeminiGenerateContent => "Gemini",
        }
    }

    pub(crate) fn wire(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai_chat",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
            Self::GeminiGenerateContent => "gemini_generate_content",
        }
    }

    pub(crate) fn url_placeholder(self) -> &'static str {
        match self {
            Self::OpenAiChat | Self::OpenAiResponses => "https://api.example.com/v1",
            Self::AnthropicMessages => "https://api.anthropic.com",
            Self::GeminiGenerateContent => "https://generativelanguage.googleapis.com/v1beta",
        }
    }

    pub(crate) fn model_placeholder(self) -> &'static str {
        match self {
            Self::OpenAiChat => "gpt-4o-mini or llama3.2",
            Self::OpenAiResponses => "gpt-4.1",
            Self::AnthropicMessages => "claude-sonnet-4-20250514",
            Self::GeminiGenerateContent => "gemini-2.5-flash",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CustomEndpointDraft {
    pub protocol: CustomProtocol,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub no_auth: bool,
    pub account_id: String,
    pub label: String,
    pub headers: Vec<(String, String)>,
    pub set_default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CustomEndpointCommand {
    pub args: Vec<String>,
    pub stdin_secret: Option<String>,
    pub account_id: Option<String>,
}

pub(crate) fn is_forbidden_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    FORBIDDEN_HEADERS.iter().any(|h| *h == lower)
}

fn extract_authority(url: &str) -> Option<&str> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| {
            let lower = trimmed.to_ascii_lowercase();
            if lower.starts_with("https://") {
                Some(&trimmed[8..])
            } else if lower.starts_with("http://") {
                Some(&trimmed[7..])
            } else {
                None
            }
        })?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, hp)| hp)
        .trim();
    if host_port.is_empty() {
        None
    } else {
        Some(host_port)
    }
}

fn extract_host(url: &str) -> Option<String> {
    let host_port = extract_authority(url)?;
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() { None } else { Some(host) }
}

pub(crate) fn is_localhost_url(url: &str) -> bool {
    let Some(host) = extract_host(url) else {
        return false;
    };
    host == "localhost"
        || host == "127.0.0.1"
        || host == "::1"
        || host == "0.0.0.0"
        || host.ends_with(".localhost")
}

pub(crate) fn is_non_localhost_http(url: &str) -> bool {
    let trimmed = url.trim();
    let is_http = trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://");
    is_http && extract_host(trimmed).is_some() && !is_localhost_url(trimmed)
}

pub(crate) fn derive_account_id_from_url(url: &str) -> Option<String> {
    let authority = extract_authority(url)?;
    let mut slug = String::new();
    let mut last_dash = true;
    for ch in authority.to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

pub(crate) fn validate_header_pair(
    key: &str,
    value: &str,
) -> Result<Option<(String, String)>, String> {
    let k = key.trim();
    let v = value.trim();
    if k.is_empty() && v.is_empty() {
        return Ok(None);
    }
    if k.is_empty() {
        return Err("Custom header key cannot be empty.".into());
    }
    if k.contains(':') || k.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!(
            "Invalid header name \"{k}\": must not contain spaces, colons, or control characters."
        ));
    }
    if v.contains('\r') || v.contains('\n') {
        return Err(format!(
            "Header \"{k}\" value must not contain line breaks."
        ));
    }
    if is_forbidden_header(k) {
        return Err(format!(
            "Header \"{k}\" is forbidden. Use the API Key field for authentication credentials."
        ));
    }
    Ok(Some((k.to_string(), v.to_string())))
}

pub(crate) fn build_custom_endpoint_command(
    draft: &CustomEndpointDraft,
) -> Result<CustomEndpointCommand, String> {
    let base_url = draft.base_url.trim();
    if base_url.is_empty() {
        return Err("Base URL is required.".into());
    }
    if extract_host(base_url).is_none() {
        return Err("Base URL must start with http:// or https:// and include a host.".into());
    }

    let model = draft.model.trim();
    if model.is_empty() {
        return Err("Model ID is required.".into());
    }

    let stdin_secret = if draft.no_auth {
        None
    } else {
        let key = draft.api_key.trim();
        if key.is_empty() {
            return Err("API key is required unless No API key is turned on.".into());
        }
        Some(key.to_string())
    };

    let mut validated_headers = Vec::new();
    for (k, v) in &draft.headers {
        if let Some(pair) = validate_header_pair(k, v)? {
            validated_headers.push(pair);
        }
    }

    let account_id = if draft.account_id.trim().is_empty() {
        derive_account_id_from_url(base_url)
    } else {
        Some(draft.account_id.trim().to_string())
    };

    let mut args = vec![
        "account".to_string(),
        "add".to_string(),
        "custom".to_string(),
        "--protocol".to_string(),
        draft.protocol.wire().to_string(),
        "--base-url".to_string(),
        base_url.to_string(),
        "--model".to_string(),
        model.to_string(),
    ];
    if let Some(id) = &account_id {
        args.push("--account".to_string());
        args.push(id.clone());
    }
    let label = draft.label.trim();
    if !label.is_empty() {
        args.push("--label".to_string());
        args.push(label.to_string());
    }
    for (k, v) in validated_headers {
        args.push("--header".to_string());
        args.push(format!("{k}:{v}"));
    }
    if draft.no_auth {
        args.push("--no-auth".to_string());
    } else {
        args.push("--api-key-stdin".to_string());
    }
    if draft.set_default {
        args.push("--default".to_string());
    }

    Ok(CustomEndpointCommand {
        args,
        stdin_secret,
        account_id,
    })
}

#[derive(Clone, Copy)]
pub(crate) struct CustomEndpointForm {
    pub open: Signal<bool>,
    pub protocol: Signal<CustomProtocol>,
    pub base_url: Signal<String>,
    pub model: Signal<String>,
    pub api_key: Signal<String>,
    pub no_auth: Signal<bool>,
    pub account_id: Signal<String>,
    pub label: Signal<String>,
    pub headers: Signal<Vec<(u64, String, String)>>,
    pub next_header_id: Signal<u64>,
    pub set_default: Signal<bool>,
    pub error: Signal<Option<String>>,
}

impl CustomEndpointForm {
    pub(crate) fn new(open: Signal<bool>) -> Self {
        open.set(false);
        Self {
            open,
            protocol: signal(CustomProtocol::OpenAiChat),
            base_url: signal(String::new()),
            model: signal(String::new()),
            api_key: signal(String::new()),
            no_auth: signal(false),
            account_id: signal(String::new()),
            label: signal(String::new()),
            headers: signal(Vec::new()),
            next_header_id: signal(1),
            set_default: signal(true),
            error: signal(None),
        }
    }

    pub(crate) fn clear_secret(self) {
        self.api_key.set(String::new());
    }

    pub(crate) fn close_and_reset(self) {
        self.clear_secret();
        self.base_url.set(String::new());
        self.model.set(String::new());
        self.no_auth.set(false);
        self.account_id.set(String::new());
        self.label.set(String::new());
        self.headers.set(Vec::new());
        self.set_default.set(true);
        self.error.set(None);
        self.open.set(false);
    }

    pub(crate) fn toggle(self) {
        if self.open.get_untracked() {
            self.close_and_reset();
        } else {
            self.error.set(None);
            self.open.set(true);
        }
    }

    fn snapshot_draft(self) -> CustomEndpointDraft {
        CustomEndpointDraft {
            protocol: self.protocol.get_untracked(),
            base_url: self.base_url.get_untracked(),
            model: self.model.get_untracked(),
            api_key: self.api_key.get_untracked(),
            no_auth: self.no_auth.get_untracked(),
            account_id: self.account_id.get_untracked(),
            label: self.label.get_untracked(),
            headers: self
                .headers
                .get_untracked()
                .into_iter()
                .map(|(_, k, v)| (k, v))
                .collect(),
            set_default: self.set_default.get_untracked(),
        }
    }
}

pub(super) fn text_field(
    placeholder: impl IntoReactive<String>,
    value: Signal<String>,
    masked: bool,
) -> View {
    let inp = input()
        .w_full()
        .text_size(px(ts::SMALL))
        .text_color(ink::text)
        .placeholder(placeholder)
        .placeholder_color(ink::faint())
        .caret_color(ink::accent())
        .masked(masked)
        .value(move || value.get())
        .on_change(move |v: &str| value.set(v.to_string()));
    view()
        .w_full()
        .h(px(28.0))
        .px(px(8.0))
        .rounded(px(R_SM))
        .border_1()
        .border_color(ink::line_strong)
        .bg(ink::card)
        .flex()
        .items_center()
        .child(inp)
}

pub(super) fn checkbox_row(label: &'static str, checked: Signal<bool>) -> View {
    row()
        .gap(px(8.0))
        .cursor_pointer()
        .on_press(move || checked.set(!checked.get_untracked()))
        .child(
            view()
                .w(px(14.0))
                .h(px(14.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(R_MD))
                .border_1()
                .border_color(move || {
                    if checked.get() {
                        ink::action()
                    } else {
                        ink::line_strong()
                    }
                })
                .bg(move || {
                    if checked.get() {
                        ink::action()
                    } else {
                        ink::card()
                    }
                })
                .child(when(
                    move || checked.get(),
                    || {
                        text("✓")
                            .text_size(px(ts::CAPTION))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hex(0xffffff))
                    },
                )),
        )
        .child(small(label).text_color(ink::text))
}

fn submit_custom_endpoint(store: Store, form: CustomEndpointForm) {
    let draft = form.snapshot_draft();
    let cmd = match build_custom_endpoint_command(&draft) {
        Ok(c) => c,
        Err(msg) => {
            form.error.set(Some(msg.clone()));
            store.toast.set(Some((msg, false)));
            return;
        }
    };
    if store.cli_busy.get_untracked() {
        store
            .toast
            .set(Some(("Alan is busy. Try again shortly.".into(), false)));
        return;
    }
    form.error.set(None);
    store.cli_busy.set(true);

    crate::state::spawn_detached(async move {
        let CustomEndpointCommand {
            args,
            stdin_secret,
            account_id,
        } = cmd;
        let outcome = blocking(move || -> anyhow::Result<Option<Result<String, String>>> {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            if let Some(secret) = stdin_secret {
                crate::cli_bridge::run_alan_sync_with_stdin(&refs, &secret)?;
            } else {
                crate::cli_bridge::run_alan_sync(&refs)?;
            }
            if let Some(id) = account_id {
                let test_res = crate::cli_bridge::run_alan_sync(&["connection", "test", &id])
                    .map_err(|e| format!("{e:#}"));
                Ok(Some(test_res))
            } else {
                Ok(None)
            }
        })
        .await;
        store.cli_busy.set(false);
        match outcome {
            Ok(Ok(Some(Ok(_)))) => {
                form.close_and_reset();
                store.refresh_routing();
                store
                    .toast
                    .set(Some(("Custom endpoint saved and verified.".into(), true)));
            }
            Ok(Ok(Some(Err(test_err)))) => {
                form.close_and_reset();
                store.refresh_routing();
                store.toast.set(Some((
                    format!("Endpoint saved, but connection test failed: {test_err}"),
                    false,
                )));
            }
            Ok(Ok(None)) => {
                form.close_and_reset();
                store.refresh_routing();
                store
                    .toast
                    .set(Some(("Custom endpoint saved.".into(), true)));
            }
            Ok(Err(err)) => {
                let msg = format!("{err:#}");
                form.error.set(Some(msg.clone()));
                store.toast.set(Some((msg, false)));
            }
            Err(_) => {
                let msg = "Failed to execute `alan account add custom`.".to_string();
                form.error.set(Some(msg.clone()));
                store.toast.set(Some((msg, false)));
            }
        }
    });
}

pub(crate) fn render_card(store: Store, form: CustomEndpointForm) -> View {
    let mut proto_bar = segmented_bar();
    for proto in CustomProtocol::ALL {
        proto_bar = proto_bar.child(segment(
            proto.label(),
            move || form.protocol.get() == proto,
            move || form.protocol.set(proto),
        ));
    }

    let headers_list = each(
        move || form.headers.get(),
        |(id, _, _)| *id,
        move |entry, _| {
            let row_id = entry.get_untracked().0;
            let key_inp = input()
                .w_full()
                .text_size(px(ts::SMALL))
                .text_color(ink::text)
                .placeholder("Header-Name")
                .placeholder_color(ink::faint())
                .caret_color(ink::accent())
                .value(move || {
                    form.headers
                        .get()
                        .into_iter()
                        .find(|(id, _, _)| *id == row_id)
                        .map(|(_, k, _)| k)
                        .unwrap_or_default()
                })
                .on_change(move |next: &str| {
                    let mut rows = form.headers.get_untracked();
                    if let Some(item) = rows.iter_mut().find(|(id, _, _)| *id == row_id) {
                        item.1 = next.to_string();
                    }
                    form.headers.set(rows);
                });
            let val_inp = input()
                .w_full()
                .text_size(px(ts::SMALL))
                .text_color(ink::text)
                .placeholder("value")
                .placeholder_color(ink::faint())
                .caret_color(ink::accent())
                .value(move || {
                    form.headers
                        .get()
                        .into_iter()
                        .find(|(id, _, _)| *id == row_id)
                        .map(|(_, _, v)| v)
                        .unwrap_or_default()
                })
                .on_change(move |next: &str| {
                    let mut rows = form.headers.get_untracked();
                    if let Some(item) = rows.iter_mut().find(|(id, _, _)| *id == row_id) {
                        item.2 = next.to_string();
                    }
                    form.headers.set(rows);
                });
            let key_forbidden = move || {
                form.headers
                    .get()
                    .iter()
                    .any(|(id, k, _)| *id == row_id && is_forbidden_header(k))
            };
            let wrap = |child, flag_forbidden: bool| {
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(R_SM))
                    .border_1()
                    .border_color(move || {
                        if flag_forbidden && key_forbidden() {
                            ink::danger()
                        } else {
                            ink::line_strong()
                        }
                    })
                    .bg(ink::card)
                    .flex()
                    .items_center()
                    .child(child)
            };
            row()
                .gap(px(6.0))
                .child(wrap(key_inp, true))
                .child(wrap(val_inp, false))
                .child(button_sized("×", Tone::Quiet, BtnSize::Xs, move || {
                    let mut rows = form.headers.get_untracked();
                    rows.retain(|(id, _, _)| *id != row_id);
                    form.headers.set(rows);
                }))
        },
    );

    let forbidden_header_warn = move || {
        form.headers.get().into_iter().find_map(|(_, k, _)| {
            if is_forbidden_header(&k) {
                Some(format!(
                    "\"{}\" is an authentication header. Put the credential in the API Key field instead.",
                    k.trim()
                ))
            } else {
                None
            }
        })
    };

    card()
        .p(px(16.0))
        .gap(px(12.0))
        .child(
            column()
                .gap(px(2.0))
                .child(title("Custom Endpoint"))
                .child(small(
                    "Connect an OpenAI-compatible, Anthropic, Gemini, or local Ollama endpoint.",
                )),
        )
        .child(
            column()
                .gap(px(4.0))
                .child(caption("Protocol"))
                .child(proto_bar),
        )
        .child(
            column()
                .gap(px(4.0))
                .child(caption("Base URL"))
                .child(text_field(
                    move || form.protocol.get().url_placeholder().to_string(),
                    form.base_url,
                    false,
                ))
                .child(when(
                    move || is_non_localhost_http(&form.base_url.get()),
                    || {
                        caption(
                            "Warning: plain http:// on a non-localhost host sends requests unencrypted.",
                        )
                        .text_color(ink::wait)
                    },
                ))
                .child(when(
                    move || is_localhost_url(&form.base_url.get()) && !form.no_auth.get(),
                    || {
                        caption(
                            "Local endpoint. Turn on No API key if the server needs no token.",
                        )
                    },
                )),
        )
        .child(
            column()
                .gap(px(4.0))
                .child(caption("Model ID"))
                .child(text_field(
                    move || form.protocol.get().model_placeholder().to_string(),
                    form.model,
                    false,
                )),
        )
        .child(
            column()
                .gap(px(4.0))
                .child(
                    row()
                        .child(caption("API Key"))
                        .child(view().flex_1())
                        .child(checkbox_row("No API key (local / Ollama)", form.no_auth)),
                )
                .child(when(
                    move || !form.no_auth.get(),
                    move || {
                        text_field(
                            "Paste API key (sent via stdin, never stored in GUI)",
                            form.api_key,
                            true,
                        )
                    },
                )),
        )
        .child(
            row()
                .gap(px(8.0))
                .child(
                    column()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(4.0))
                        .child(caption("Profile ID (optional)"))
                        .child(text_field(
                            move || {
                                derive_account_id_from_url(&form.base_url.get())
                                    .unwrap_or_else(|| "auto-derived from host".to_string())
                            },
                            form.account_id,
                            false,
                        )),
                )
                .child(
                    column()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(4.0))
                        .child(caption("Display Label (optional)"))
                        .child(text_field("e.g. Local Ollama", form.label, false)),
                ),
        )
        .child(
            column()
                .gap(px(6.0))
                .child(
                    row()
                        .child(caption("Custom HTTP Headers"))
                        .child(view().flex_1())
                        .child(button_sized(
                            "+ Add Header",
                            Tone::Plain,
                            BtnSize::Xs,
                            move || {
                                let id = form.next_header_id.get_untracked();
                                form.next_header_id.set(id + 1);
                                let mut rows = form.headers.get_untracked();
                                rows.push((id, String::new(), String::new()));
                                form.headers.set(rows);
                            },
                        )),
                )
                .child(headers_list)
                .child(when(
                    move || forbidden_header_warn().is_some(),
                    move || {
                        caption(move || forbidden_header_warn().unwrap_or_default())
                            .text_color(ink::danger)
                    },
                )),
        )
        .child(when(
            move || form.error.get().is_some(),
            move || {
                view()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(R_SM))
                    .bg(ink::danger_wash)
                    .child(
                        small(move || form.error.get().unwrap_or_default())
                            .text_color(ink::danger),
                    )
            },
        ))
        .child(
            row()
                .gap(px(8.0))
                .child(checkbox_row("Set as default", form.set_default))
                .child(view().flex_1())
                .child(button_sized("Cancel", Tone::Quiet, BtnSize::Sm, move || {
                    form.close_and_reset();
                }))
                .child(button_sized(
                    "Save & Test",
                    Tone::Primary,
                    BtnSize::Sm,
                    move || submit_custom_endpoint(store, form),
                )),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_draft() -> CustomEndpointDraft {
        CustomEndpointDraft {
            protocol: CustomProtocol::OpenAiChat,
            base_url: "https://api.example.com/v1".into(),
            model: "gpt-4o-mini".into(),
            api_key: "sk-super-secret-value-12345".into(),
            no_auth: false,
            account_id: String::new(),
            label: "My Gateway".into(),
            headers: vec![("X-Org".into(), "acme".into())],
            set_default: true,
        }
    }

    #[test]
    fn builds_cli_args_without_ever_putting_secret_in_argv() {
        let draft = sample_draft();
        let cmd = match build_custom_endpoint_command(&draft) {
            Ok(c) => c,
            Err(e) => panic!("expected valid command, got error: {e}"),
        };
        assert_eq!(
            cmd.stdin_secret.as_deref(),
            Some("sk-super-secret-value-12345")
        );
        assert_eq!(cmd.account_id.as_deref(), Some("api-example-com"));
        assert!(
            !cmd.args
                .iter()
                .any(|a| a.contains("sk-super-secret-value-12345")),
            "secret must never appear in argv: {:?}",
            cmd.args
        );
        assert_eq!(
            cmd.args,
            vec![
                "account",
                "add",
                "custom",
                "--protocol",
                "openai_chat",
                "--base-url",
                "https://api.example.com/v1",
                "--model",
                "gpt-4o-mini",
                "--account",
                "api-example-com",
                "--label",
                "My Gateway",
                "--header",
                "X-Org:acme",
                "--api-key-stdin",
                "--default",
            ]
        );
    }

    #[test]
    fn builds_no_auth_local_endpoint_without_stdin_secret() {
        let mut draft = sample_draft();
        draft.protocol = CustomProtocol::AnthropicMessages;
        draft.base_url = "http://localhost:11434/v1".into();
        draft.model = "qwen3:32b".into();
        draft.no_auth = true;
        draft.api_key = "ignored-secret".into();
        draft.account_id = "ollama".into();
        draft.label.clear();
        draft.headers.clear();
        draft.set_default = false;

        let cmd = match build_custom_endpoint_command(&draft) {
            Ok(c) => c,
            Err(e) => panic!("expected valid command, got error: {e}"),
        };
        assert_eq!(cmd.stdin_secret, None);
        assert_eq!(cmd.account_id.as_deref(), Some("ollama"));
        assert!(cmd.args.contains(&"--no-auth".to_string()));
        assert!(!cmd.args.contains(&"--api-key-stdin".to_string()));
        assert!(!cmd.args.contains(&"--default".to_string()));
        assert!(!cmd.args.iter().any(|a| a.contains("ignored-secret")));
    }

    #[test]
    fn rejects_forbidden_auth_headers_case_insensitively() {
        for forbidden in [
            "Authorization",
            "authorization",
            "X-API-Key",
            "x-goog-api-key",
            "Proxy-Authorization",
            "Cookie",
        ] {
            assert!(is_forbidden_header(forbidden));
            let mut draft = sample_draft();
            draft.headers = vec![(forbidden.into(), "secret".into())];
            let err = match build_custom_endpoint_command(&draft) {
                Ok(c) => panic!("expected error for header {forbidden}, got {c:?}"),
                Err(e) => e,
            };
            assert!(
                err.contains("forbidden"),
                "unexpected error for {forbidden}: {err}"
            );
        }
    }

    #[test]
    fn validates_urls_and_localhost_detection() {
        assert!(is_localhost_url("http://localhost:11434/v1"));
        assert!(is_localhost_url("http://127.0.0.1:8080/v1"));
        assert!(is_localhost_url("http://[::1]:11434/v1"));
        assert!(!is_localhost_url("https://api.example.com/v1"));

        assert!(is_non_localhost_http("http://api.example.com/v1"));
        assert!(!is_non_localhost_http("https://api.example.com/v1"));
        assert!(!is_non_localhost_http("http://localhost:11434/v1"));

        assert_eq!(
            derive_account_id_from_url("http://localhost:11434/v1").as_deref(),
            Some("localhost-11434")
        );
        assert_eq!(
            derive_account_id_from_url("https://api.deepseek.com/v1").as_deref(),
            Some("api-deepseek-com")
        );

        let mut empty_url = sample_draft();
        empty_url.base_url = "   ".into();
        assert!(build_custom_endpoint_command(&empty_url).is_err());

        let mut bad_scheme = sample_draft();
        bad_scheme.base_url = "ftp://example.com".into();
        assert!(build_custom_endpoint_command(&bad_scheme).is_err());

        let mut missing_key = sample_draft();
        missing_key.api_key = "   ".into();
        assert!(build_custom_endpoint_command(&missing_key).is_err());
    }
}
