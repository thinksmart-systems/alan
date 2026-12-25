//! The focused Agent and the cross-project Yield inspector use the same request options.
use crate::{
    agent_bridge::ids,
    components::*,
    model::{PendingRequest, RequestKind, is_reject, option_label},
    state::{Attention, Store, compact_path, preview},
    tactile,
};
use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::{InputParts, use_part};

fn humanize_capability(cap: &str) -> String {
    match cap.trim().to_ascii_lowercase().as_str() {
        "fs.write" | "file.write" | "write_file" | "edit_file" => "Modify project files".into(),
        "fs.read" | "file.read" | "read_file" => "Read files".into(),
        "shell.exec" | "bash" | "exec" | "command" | "run_command" => "Run a shell command".into(),
        "host.mount" | "mount" => "Access a host folder".into(),
        "net.http" | "network" | "web" => "Access the network".into(),
        other => other.replace(['.', '_', '-'], " "),
    }
}

fn looks_like_raw_payload(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.lines().count() > 2
        || trimmed.chars().count() > 180
        || trimmed.starts_with('{')
        || trimmed.starts_with('[')
        || trimmed.starts_with("diff --git")
        || trimmed.contains("```")
}

/// Splits a pending request into `(headline, plain_language_scope, retained_raw_detail)`,
/// preserving any truncated/replaced title or raw payload under "Details".
fn format_request_copy(request: &PendingRequest) -> (String, Option<String>, Option<String>) {
    let original_title = request.title.trim();
    let headline = if !original_title.is_empty() && !looks_like_raw_payload(original_title) {
        original_title.to_string()
    } else if let Some(cap) = request
        .capability
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        humanize_capability(cap)
    } else {
        preview(original_title, 96)
    };

    let mut scope_parts = Vec::new();
    if let Some(cap) = request
        .capability
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let human = humanize_capability(cap);
        if !headline
            .to_ascii_lowercase()
            .contains(&human.to_ascii_lowercase())
        {
            scope_parts.push(human);
        }
    }
    if let Some(reason) = request
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        scope_parts.push(preview(reason, 140));
    }

    let mut retained_parts = Vec::new();
    if !original_title.is_empty() && headline != original_title {
        retained_parts.push(original_title.to_string());
    }
    if let Some(detail) = request
        .detail
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if looks_like_raw_payload(detail) {
            if !retained_parts.iter().any(|p| p == detail) {
                retained_parts.push(detail.to_string());
            }
        } else if detail != headline && !scope_parts.iter().any(|p| p == detail) {
            scope_parts.push(detail.to_string());
        }
    }

    let scope = (!scope_parts.is_empty()).then(|| scope_parts.join(" · "));
    let retained_raw = (!retained_parts.is_empty()).then(|| retained_parts.join("\n\n"));
    (headline, scope, retained_raw)
}

/// A decision: natural-language intent and choices up front; raw details,
/// capability, kind, and namespace source behind "Details".
pub(crate) fn render(store: Store, attention: Attention) -> View {
    let request = attention.request.clone();
    let (headline, scope, raw_detail) = format_request_copy(&request);
    let id = attention.identity();
    let details_id = id.clone();
    let toggle_id = id.clone();
    let mut head = column()
        .gap(px(4.0))
        .child(
            row().gap(px(6.0)).child(status_dot(8.0, ink::wait)).child(
                small("Waiting for approval")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ink::wait),
            ),
        )
        .child(title(headline));
    if let Some(scope) = &scope {
        head = head.child(body(scope.clone()).text_color(ink::muted));
    }
    if let Some(q) = &request.question
        && !q.prompt.is_empty()
        && Some(&q.prompt) != request.detail.as_ref()
    {
        head = head.child(body(q.prompt.clone()).text_color(ink::muted));
    }

    let reason = request.reason.clone();
    let capability = request.capability.clone();
    let source = attention.source.clone();
    let raw_kind = request.raw_kind;
    let details = when(
        move || store.details_open.get().as_deref() == Some(details_id.as_str()),
        move || {
            let mut d = column().gap(px(4.0));
            if let Some(raw) = &raw_detail {
                d = d.child(mono_small(raw.clone()).selectable(true));
            }
            if let Some(reason) = &reason {
                d = d.child(small(format!("Why: {reason}")));
            }
            if let Some(capability) = &capability {
                d = d.child(small(format!("Capability: {capability}")));
            }
            let compact_src = compact_path(&source, 64);
            let full_src = source.clone();
            let mut src_view = path(compact_src);
            if source.chars().count() > 64 {
                src_view = src_view.tooltip(crate::desktop::hint(full_src));
            }
            let inner = d.child(small(format!("Kind: {raw_kind}"))).child(src_view);
            let well = column()
                .p(px(12.0))
                .rounded(px(R_SM))
                .bg(ink::well)
                .child(tactile::stagger_content(inner, 60.0, 120.0));
            tactile::reveal(well, 0.0, -6.0, None, tactile::EXPAND_MS, true)
        },
    );

    let decision_card = card()
        .relative()
        .rounded(px(R_MD))
        .overflow_hidden()
        .child(
            view()
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .w(px(3.))
                .h_full()
                .bg(ink::wait),
        )
        .p(px(16.0))
        .gap(px(12.0))
        .child(row().items_start().child(head.flex_1()).child(button(
            move || {
                if store.details_open.get().as_deref() == Some(id.as_str()) {
                    "Hide details"
                } else {
                    "Details"
                }
            },
            Tone::Quiet,
            move || {
                let id = toggle_id.clone();
                store.details_open.update(|open| {
                    *open = if open.as_deref() == Some(id.as_str()) {
                        None
                    } else {
                        Some(id)
                    }
                })
            },
        )))
        .child(details)
        .child(answers(store, &attention));
    tactile::reveal(decision_card, 0.0, 10.0, Some(0.98), tactile::CARD_MS, true)
}

/// Denies a pending confirmation using its exact wire choice and, when a
/// non-empty steering note is provided, preserves or submits it as follow-up guidance.
pub(crate) fn deny_with_steering(
    store: Store,
    attention: &Attention,
    reject_choice: &str,
    note: &str,
) {
    store.respond(attention, reject_choice);
    let trimmed = note.trim();
    if trimmed.is_empty() {
        return;
    }
    store.draft.set(trimmed.to_string());
    let matches_focused = store
        .focused()
        .is_some_and(|i| i.key() == attention.key && i.agent_path() == attention.agent);
    if matches_focused {
        store.submit(false);
    }
}

pub(crate) fn answers(store: Store, attention: &Attention) -> View {
    let request = &attention.request;
    let mut choices = row().gap(px(12.0));
    if !request.answerable_here() {
        let target = attention.clone();
        let focused = move || {
            store
                .focused()
                .is_some_and(|i| i.key() == target.key && i.agent_path() == target.agent)
        };
        let target = attention.clone();
        let current = focused.clone();
        choices = choices
            .child(small(
                "This form has several fields. Answer it in the terminal.",
            ))
            .child(view().flex_1())
            .child(button(
                move || {
                    if current() {
                        "Copy attach command"
                    } else {
                        "Jump to Agent"
                    }
                },
                Tone::Plain,
                move || {
                    if focused() {
                        store.copy_attach()
                    } else {
                        store.jump_to_yield(&target)
                    }
                },
            ));
    } else if request.kind == RequestKind::Confirmation {
        let guard_hint = signal(false);
        let deny_note_open = signal(false);
        let deny_note = signal(String::new());
        let reject_choice = request.choices().into_iter().find(|o| is_reject(o));
        choices = choices.justify_end().flex_wrap().gap(px(6.));
        if let Some(meta) = &request.browser {
            let key = attention.key.clone();
            let tab = meta.tab_id.clone();
            let linked_takeover_id = meta.is_takeover.then(|| attention.identity());
            let label = if meta.is_takeover {
                "Open Browser Takeover"
            } else {
                "Inspect Browser Viewport"
            };
            choices = choices.child(button_sized(label, Tone::Plain, BtnSize::Xs, move || {
                store.open_browser_viewport(
                    Some(key.clone()),
                    tab.clone(),
                    linked_takeover_id.clone(),
                );
            }));
        }
        for option in request.choices() {
            let reject = is_reject(&option);
            let tone = if reject {
                Tone::Danger
            } else if Some(&option) == request.default_option.as_ref()
                || (request.default_option.is_none() && option == "approve")
            {
                Tone::Primary
            } else {
                Tone::Plain
            };
            let attention = attention.clone();
            choices = choices.child(button_sized(
                option_label(&option),
                tone,
                BtnSize::Xs,
                move || {
                    if !reject && store.composer_typing_guarded() {
                        guard_hint.set(true);
                        crate::state::spawn_detached(async move {
                            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
                            let _ = guard_hint.try_set(false);
                        });
                        return;
                    }
                    store.respond(&attention, &option);
                },
            ));
        }
        if let Some(reject_wire) = reject_choice {
            choices = choices.child(button_sized(
                move || {
                    if deny_note_open.get() {
                        "Hide note"
                    } else {
                        "Deny + note"
                    }
                },
                Tone::Quiet,
                BtnSize::Xs,
                move || deny_note_open.update(|v| *v = !*v),
            ));
            let att_submit = attention.clone();
            let wire_submit = reject_wire.clone();
            let att_btn = attention.clone();
            let wire_btn = reject_wire;
            return column()
                .gap(px(8.))
                .child(choices)
                .child(when(
                    move || guard_hint.get(),
                    || {
                        small("Paused briefly while typing — click again to confirm.")
                            .text_color(ink::muted)
                    },
                ))
                .child(when(
                    move || deny_note_open.get(),
                    move || {
                        let att_s = att_submit.clone();
                        let wire_s = wire_submit.clone();
                        let att_b = att_btn.clone();
                        let wire_b = wire_btn.clone();
                        row()
                            .gap(px(6.))
                            .items_center()
                            .child(
                                view()
                                    .flex_1()
                                    .h(px(28.))
                                    .px(px(10.))
                                    .justify_center()
                                    .rounded(px(R_SM))
                                    .border_1()
                                    .border_color(ink::line_strong)
                                    .bg(ink::card)
                                    .child(
                                        input()
                                            .placeholder("Tell Alan what to do instead…")
                                            .value(move || deny_note.get())
                                            .on_change(move |v: &str| deny_note.set(v.to_string()))
                                            .on_submit(move |v: &str| {
                                                deny_note_open.set(false);
                                                deny_with_steering(store, &att_s, &wire_s, v);
                                                deny_note.set(String::new());
                                            }),
                                    ),
                            )
                            .child(button_sized(
                                "Deny & guide",
                                Tone::Danger,
                                BtnSize::Xs,
                                move || {
                                    let note = deny_note.get_untracked();
                                    deny_note_open.set(false);
                                    deny_with_steering(store, &att_b, &wire_b, &note);
                                    deny_note.set(String::new());
                                },
                            ))
                    },
                ));
        }
        return column().gap(px(6.)).child(choices).child(when(
            move || guard_hint.get(),
            || {
                small("Paused briefly while typing — click again to confirm.")
                    .text_color(ink::muted)
            },
        ));
    } else {
        for (wire, label) in request.quick_answers() {
            let attention = attention.clone();
            choices = choices.child(button(label, Tone::Plain, move || {
                store.respond(&attention, &wire)
            }));
        }
        let submit = attention.clone();
        let send = attention.clone();
        let answer_parts = use_part::<InputParts>(ids::YIELD_ANSWER_DRAFT);
        let answer_input = {
            let inp = input()
                .placeholder("Or type an answer")
                .value(move || store.answer_draft.get())
                .on_submit(move |v: &str| {
                    if !v.trim().is_empty() {
                        store.respond(&submit, v)
                    }
                });
            if let Some(p) = answer_parts {
                p.bind_text_input(inp)
            } else {
                inp.on_change(move |v: &str| store.answer_draft.set(v.to_string()))
            }
        };
        choices = choices
            .child(
                view()
                    .flex_1()
                    .h(px(28.0))
                    .px(px(10.0))
                    .justify_center()
                    .rounded(px(R_SM))
                    .border_1()
                    .border_color(ink::line_strong)
                    .bg(ink::card)
                    .child(answer_input),
            )
            .child(button("Answer", Tone::Primary, move || {
                let answer = store.answer_draft.get_untracked();
                if !answer.trim().is_empty() {
                    store.respond(&send, &answer)
                }
            }));
    }

    choices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_request_copy_leads_with_plain_language_and_preserves_replaced_title_and_raw_detail() {
        let req = PendingRequest::from_files(
            "r1",
            "confirmation",
            "Run cargo test",
            r#"{
                "title": "Run workspace tests",
                "details": {
                    "capability": "shell.exec",
                    "policy": { "reason": "Verify the patch before finishing" }
                }
            }"#,
        );
        let (headline, scope, raw_detail) = format_request_copy(&req);
        assert_eq!(headline, "Run workspace tests");
        assert_eq!(
            scope.as_deref(),
            Some("Run a shell command · Verify the patch before finishing")
        );
        assert_eq!(raw_detail, None);

        let mut raw_req = PendingRequest::from_files(
            "r2",
            "confirmation",
            "Apply patch",
            r#"{"title":"Apply patch","details":"diff --git a/src/a.rs b/src/a.rs\n+let x = 1;\n+let y = 2;"}"#,
        );
        raw_req.capability = Some("fs.write".into());
        let (raw_headline, raw_scope, deferred) = format_request_copy(&raw_req);
        assert_eq!(raw_headline, "Apply patch");
        assert_eq!(raw_scope.as_deref(), Some("Modify project files"));
        assert!(deferred.is_some());

        // Long/multi-line title replaced by capability label must still be preserved under Details.
        let long_title = "line1: deploy service\nline2: target=prod\nline3: flags=--force";
        let mut long_req = PendingRequest::from_files(
            "r3",
            "confirmation",
            long_title,
            r#"{"details":{"capability":"shell.exec"}}"#,
        );
        long_req.title = long_title.into();
        let (long_headline, _, preserved) = format_request_copy(&long_req);
        assert_eq!(long_headline, "Run a shell command");
        assert_eq!(preserved.as_deref(), Some(long_title));
    }

    #[test]
    fn deny_with_steering_preserves_guidance_note_in_draft() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        let req = PendingRequest::from_files("r4", "confirmation", "Run rm -rf", "{}");
        let att = Attention {
            key: "boot-1".into(),
            agent: "/agent/root".into(),
            instance_label: "alan".into(),
            source: "/agent/root/yield/r4".into(),
            request: req,
        };
        harness.with_agent(move |_| {
            deny_with_steering(store, &att, "reject", "  Use git clean -n instead  ");
            assert_eq!(store.draft.get_untracked(), "Use git clean -n instead");
        });
    }
}
