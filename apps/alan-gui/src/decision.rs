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
        "package_stage" => "Stage a remote Quartermaster package".into(),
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

/// Prefer the launch binding to a model-supplied title. Two independent sessions
/// on the same Host can have identical titles and request IDs.
pub(crate) fn child_workstream_name(store: Store, attention: &Attention) -> (bool, Option<String>) {
    store
        .with_focused(|inst| {
            let is_child = inst.key() == attention.key && inst.agent_path() != attention.agent;
            if !is_child {
                return (false, None);
            }
            let name = store.root_peer_label(inst, &attention.agent);
            (true, name)
        })
        .unwrap_or((false, None))
}

/// Inline decision section fused flat inside the Activity Shelf: natural-language
/// intent and choices up front, optional quiet `‹ 1 of N ›` pager when multiple
/// decisions are pending, and raw evidence + child jump behind "Details".
pub(crate) fn render_inline(
    store: Store,
    attention: Attention,
    pager: impl Fn() -> Option<(usize, usize)> + Copy + 'static,
) -> View {
    let request = attention.request.clone();
    let (headline, scope, raw_detail) = format_request_copy(&request);
    let id = attention.identity();
    let details_id = id.clone();
    let toggle_id = id.clone();
    let (is_child, child_name) = child_workstream_name(store, &attention);
    let status_text = if request.kind == RequestKind::Confirmation {
        "Waiting for approval"
    } else {
        "Needs your answer"
    };
    let eyebrow = row()
        .gap(px(6.0))
        .items_center()
        .child(status_dot(6.0, ink::wait))
        .child(
            small(status_text)
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink::wait),
        );
    let mut head = column().gap(px(3.0)).child(eyebrow);
    if is_child {
        let owner = child_name.map_or_else(
            || attention.agent.clone(),
            |n| format!("{n} · {}", attention.agent),
        );
        head = head.child(small(owner).text_color(ink::muted));
    }
    head = head.child(title(headline));
    if let Some(scope) = &scope {
        head = head.child(body(scope.clone()).text_color(ink::muted));
    }
    if let Some(q) = &request.question
        && !q.prompt.is_empty()
        && Some(&q.prompt) != request.detail.as_ref()
    {
        head = head.child(body(q.prompt.clone()).text_color(ink::muted));
    }

    if let Some(meta) = &request.quartermaster {
        let mut qm_badges = row().flex_wrap().gap(px(6.0));
        qm_badges = qm_badges.child(tag_toned(
            if meta.is_upgrade {
                "Quartermaster Upgrade"
            } else {
                "Agent-Staged Package"
            },
            ink::accent,
            ink::accent_wash,
        ));
        if let Some(tap) = &meta.tap {
            qm_badges = qm_badges.child(tag_toned(format!("tap: {tap}"), ink::muted, ink::select));
        }
        if meta.has_unpinned_runner() {
            qm_badges = qm_badges.child(tag_toned("unpinned_runner", ink::wait, ink::warn_wash));
        }
        head = head.child(qm_badges);
    }

    let reason = request.reason.clone();
    let capability = request.capability.clone();
    let source = attention.source.clone();
    let raw_kind = request.raw_kind;
    let jump_target = is_child.then(|| attention.clone());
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
            let mut inner = d.child(small(format!("Kind: {raw_kind}"))).child(src_view);
            if let Some(target) = jump_target.clone() {
                inner = inner.child(row().pt(px(2.0)).child(button_sized(
                    "Open agent",
                    Tone::Quiet,
                    BtnSize::Xs,
                    move || store.jump_to_yield(&target),
                )));
            }
            let well = column()
                .p(px(10.0))
                .rounded(px(R_SM))
                .bg(ink::well)
                .child(tactile::stagger_content(inner, 60.0, 120.0));
            tactile::reveal(well, 0.0, -6.0, None, tactile::EXPAND_MS, true)
        },
    );

    let tape = attention.clone();
    let header_controls = row()
        .gap(px(4.0))
        .items_center()
        .child(when(
            move || pager().is_some_and(|(_, total)| total > 1),
            move || {
                row()
                    .gap(px(4.0))
                    .items_center()
                    .child(button_sized("‹", Tone::Quiet, BtnSize::Xs, move || {
                        store.step_inline_attention(-1);
                    }))
                    .child(
                        text(move || {
                            pager()
                                .map(|(idx, total)| format!("{} of {}", idx + 1, total))
                                .unwrap_or_default()
                        })
                        .font_family(MONO)
                        .tabular_nums()
                        .text_size(px(ts::CAPTION))
                        .text_color(ink::muted),
                    )
                    .child(button_sized("›", Tone::Quiet, BtnSize::Xs, move || {
                        store.step_inline_attention(1);
                    }))
            },
        ))
        .child(
            button_sized("Tape ↗", Tone::Plain, BtnSize::Xs, move || {
                if store
                    .current_inline_attention()
                    .is_some_and(|(_, _, a)| a == tape)
                {
                    store.inspect_tape(&tape.key, &tape.agent);
                }
            })
            .test_id("alan.decision.tape"),
        )
        .child(button_sized(
            move || {
                if store.details_open.get().as_deref() == Some(id.as_str()) {
                    "Hide details"
                } else {
                    "Details"
                }
            },
            Tone::Quiet,
            BtnSize::Xs,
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
        ));

    let section = column()
        .px(px(12.0))
        .py(px(10.0))
        .gap(px(10.0))
        .child(
            row()
                .items_start()
                .gap(px(8.0))
                .child(head.flex_1().min_w(px(0.0)))
                .child(header_controls),
        )
        .child(details)
        .child(answers(store, &attention));
    tactile::reveal(section, 0.0, 6.0, None, tactile::CARD_MS, true)
}

// A queued press can run after the card closed or its binding was retired.
fn answer_selected(store: Store, attention: &Attention, answer: &str) -> bool {
    store
        .yield_selection
        .with_untracked(|shown| shown.as_ref() == Some(attention))
        && store.respond(attention, answer)
}

/// Denies a pending confirmation using its exact wire choice and, when a
/// non-empty steering note is provided, sends it directly to `(attention.key, attention.agent)`
/// with empty mounts/chips so unrelated composer drafts and attachments stay untouched.
pub(crate) fn deny_with_steering(
    store: Store,
    attention: &Attention,
    reject_choice: &str,
    note: &str,
) {
    let responded = answer_selected(store, attention, reject_choice);
    let trimmed = note.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Err(msg) = crate::model::parse_submission_intent(trimmed) {
        store.toast.set(Some((msg.into(), false)));
        return;
    }
    let target_live = store.instances.with_untracked(|list| {
        let Some(inst) = list
            .iter()
            .find(|i| i.key() == attention.key && i.link == crate::state::Link::Live)
        else {
            return Err("Host is offline; steering note was not sent.");
        };
        if inst.snap_current()
            && inst.agent_path() == attention.agent
            && inst.snap.child_issue.is_some()
        {
            return Err("Target agent unavailable; steering note was not sent.");
        }
        if inst
            .snap
            .processes
            .iter()
            .any(|p| p.agent_path == attention.agent && p.status == "exited")
        {
            return Err("Target agent unavailable; steering note was not sent.");
        }
        Ok(())
    });
    if let Err(msg) = target_live {
        store.toast.set(Some((msg.into(), false)));
        return;
    }
    if !responded {
        store.toast.set(Some((
            "The request changed. Steering note was not sent.".into(),
            false,
        )));
        return;
    }
    store.send(crate::worker::Intent::SubmitScoped {
        model: store.desktop.chat_model(&attention.key, &attention.agent),
        key: attention.key.clone(),
        agent: attention.agent.clone(),
        body: trimmed.to_string(),
        steer: false,
        mounts: Vec::new(),
    });
}

pub(crate) fn answers(store: Store, attention: &Attention) -> View {
    let request = &attention.request;
    let mut choices = row().flex_wrap().gap(px(6.));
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
        choices = choices.justify_end();
        if let Some(meta) = &request.quartermaster {
            let boot_key = attention.key.clone();
            let staged_id = meta.staged_id.clone();
            choices = choices.child(button_sized(
                "Review in Quartermaster ↗",
                Tone::Plain,
                BtnSize::Xs,
                move || {
                    store.open_quartermaster_review_for_boot(
                        Some(boot_key.clone()),
                        Some(staged_id.clone()),
                    )
                },
            ));
        }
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
                    answer_selected(store, &attention, &option);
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
                answer_selected(store, &attention, &wire);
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
                        answer_selected(store, &submit, v);
                    }
                });
            if let Some(p) = answer_parts {
                p.bind_text_input(inp)
            } else {
                inp.on_change(move |v: &str| store.answer_draft.set(v.to_string()))
            }
        };
        let reply = row()
            .gap(px(6.))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.))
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
                    answer_selected(store, &send, &answer);
                }
            }));
        return column().gap(px(6.)).child(choices).child(reply);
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
    fn deny_with_steering_preserves_composer_draft_and_delivers_directly_to_root_and_child() {
        use crate::model::MountChip;
        use crate::worker::Intent;
        use std::path::PathBuf;

        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let mut rx = store.record_intents();
            let inst =
                crate::agent_bridge::tests::mock_live_instance("boot-1", "/agent/8", "/agent/8");
            store.instances.set(vec![inst]);
            store.focus.set(Some("boot-1".into()));

            // Unsent composer draft, chips, and mounts MUST remain untouched.
            store.draft.set("unsent user draft".into());
            store
                .mount_chips
                .set(vec![MountChip::new(PathBuf::from("/tmp/docs"), false)]);
            store.composer_chips.update(|c| {
                c.add_reference(
                    "agent:boot-1:/agent/8",
                    "@/mnt/work/src/lib.rs".into(),
                    String::new(),
                );
                let _ = c.maybe_extract_paste("agent:boot-1:/agent/8", "", "1\n2\n3\n4");
            });

            // (a) Root denial + steering note sends Respond + SubmitScoped with empty mounts/chips.
            let root_att = Attention {
                key: "boot-1".into(),
                agent: "/agent/8".into(),
                instance_label: "alan".into(),
                source: "/agent/8/requests/r4".into(),
                request: PendingRequest::from_files("r4", "confirmation", "Run rm -rf", "{}"),
            };
            store
                .instances
                .update(|list| list[0].snap.requests.push(root_att.request.clone()));
            store.select_yield(&root_att);
            deny_with_steering(store, &root_att, "reject", "  Use git clean -n instead  ");

            assert!(matches!(
                rx.try_recv(),
                Ok(Intent::Respond { key, agent, request_id, .. })
                    if key == "boot-1" && agent == "/agent/8" && request_id == "r4"
            ));
            assert!(matches!(
                rx.try_recv(),
                Ok(Intent::SubmitScoped { key, agent, body, steer: false, mounts, .. })
                    if key == "boot-1"
                        && agent == "/agent/8"
                        && body == "Use git clean -n instead"
                        && mounts.is_empty()
            ));
            assert_eq!(store.draft.get_untracked(), "unsent user draft");
            assert_eq!(store.mount_chips.get_untracked().len(), 1);
            assert!(
                store
                    .composer_chips
                    .with_untracked(|c| c.has_any("agent:boot-1:/agent/8"))
            );

            // (b) Child denial + steering note while focused on Root delivers directly to child.
            store.instances.update(|list| {
                let snap = &mut list[0].snap;
                snap.root_known = true;
                snap.observed = Some(std::time::Instant::now());
                snap.peers_observed = snap.observed;
                snap.processes.push(crate::model::ProcessNode {
                    pid: 12,
                    parent_pid: Some(8),
                    agent_path: "/agent/12".into(),
                    status: "running".into(),
                    title: "Edit file".into(),
                });
                let mut request =
                    PendingRequest::from_files("r5", "confirmation", "Edit file", "{}");
                request.review = Some("review".into());
                snap.peers.push(crate::client::Peer {
                    path: "/agent/12".into(),
                    requests: vec![request],
                    requests_complete: true,
                    ..Default::default()
                })
            });
            let child_att = store
                .inline_attention()
                .into_iter()
                .find(|a| a.agent == "/agent/12")
                .unwrap();
            store.select_yield(&child_att);
            deny_with_steering(store, &child_att, "reject", "Keep the diff smaller");

            assert!(matches!(
                rx.try_recv(),
                Ok(Intent::Respond { key, agent, request_id, .. })
                    if key == "boot-1" && agent == "/agent/12" && request_id == "r5"
            ));
            assert!(matches!(
                rx.try_recv(),
                Ok(Intent::SubmitScoped { key, agent, body, steer: false, mounts, .. })
                    if key == "boot-1"
                        && agent == "/agent/12"
                        && body == "Keep the diff smaller"
                        && mounts.is_empty()
            ));
            assert_eq!(store.draft.get_untracked(), "unsent user draft");

            store.instances.update(|list| list[0].snap.peers.clear());
            deny_with_steering(store, &child_att, "reject", "Do not send this stale note");
            assert!(rx.try_recv().is_err());

            // (c) Offline boot falls back to a toast without touching composer draft or submitting.
            let offline_att = Attention {
                key: "boot-offline".into(),
                agent: "/agent/99".into(),
                instance_label: "offline".into(),
                source: "/agent/99/requests/r6".into(),
                request: PendingRequest::from_files("r6", "confirmation", "Push", "{}"),
            };
            deny_with_steering(store, &offline_att, "reject", "Hold off");

            assert!(rx.try_recv().is_err());
            assert_eq!(store.draft.get_untracked(), "unsent user draft");
            assert!(
                store
                    .toast
                    .get_untracked()
                    .is_some_and(|(msg, ok)| !ok && msg.contains("offline"))
            );
        });
    }
}
