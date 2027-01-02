use super::*;

#[test]
fn decode_file_url_handles_spaces_utf8_and_localhost() {
    assert_eq!(
        decode_file_url("file:///tmp/my%20folder/"),
        Some(PathBuf::from("/tmp/my folder"))
    );
    assert_eq!(
        decode_file_url("file://localhost/Users/dev/%E4%B8%AD%E6%96%87"),
        Some(PathBuf::from("/Users/dev/中文"))
    );
    assert_eq!(decode_file_url("https://example.com"), None);
}

#[test]
fn groups_adjacent_read_only_actions_into_action_summary() {
    let mk = |id: &str, name: &str, status: &str| ActionReceipt {
        evaluation: None,
        observed_evaluation: None,
        id: id.into(),
        name: name.into(),
        status: status.into(),
        title: name.into(),
        command: None,
        child_run: None,
        child_reply: None,
        diff_stats: None,
        input_number: Some(1),
        in_current_turn: true,
    };
    let grouped = group_actions(vec![
        mk("a1", "read_file", "ok"),
        mk("a2", "grep", "ok"),
        mk("a3", "bash", "running"),
        mk("a4", "cat", "ok"),
    ]);
    assert_eq!(grouped.len(), 3);
    assert!(grouped[0].read_only);
    assert_eq!(grouped[0].items.len(), 2);
    assert!(!grouped[1].read_only);
    assert_eq!(grouped[1].items.len(), 1);
    assert!(grouped[2].read_only);
    assert_eq!(grouped[2].items.len(), 1);
}

#[test]
fn slash_and_at_mention_helpers_match_expected_tokens() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        assert_eq!(slash_popover_items(store, "/mo").len(), 2);
        assert_eq!(slash_popover_items(store, "/mou")[0].0, "/mount");
        assert!(slash_popover_items(store, "/mount foo").is_empty());
        assert_eq!(slash_popover_items(store, "/posture ").len(), 3);
        assert_eq!(slash_popover_items(store, "/posture tr").len(), 1);
    });

    assert_eq!(active_at_mention("check @src/main"), Some("src/main"));
    assert_eq!(active_at_mention("plain text"), None);
    assert_eq!(active_at_mention("hello\u{3000}world"), None);
    assert_eq!(active_at_mention("hello\u{00a0}world"), None);
    assert_eq!(
        active_at_mention("hello\u{3000}@src/main"),
        Some("src/main")
    );
    assert_eq!(
        replace_active_at_mention("check @src", "src/lib.rs"),
        "check @src/lib.rs "
    );
    assert_eq!(
        replace_active_at_mention("hello\u{3000}@src", "src/lib.rs"),
        "hello\u{3000}@src/lib.rs "
    );
}

fn bash_action(id: &str, status: &str, raw: &str) -> ActionReceipt {
    ActionReceipt::from_files(id, "bash", status, raw)
}

fn mk_msg(role: Role, text: &str) -> Message {
    Message {
        frame: None,
        source: None,
        submission_id: None,
        output: None,
        role,
        text: text.into(),
    }
}

#[test]
fn only_observed_local_commands_survive_until_the_next_possible_edit() {
    let passing = bash_action(
        "a0",
        "completed",
        r#"{"title":"Bash cargo test","exit_code":0,"presentation":{"form":"command","cmdline":"cargo test","exit_code":0}}"#,
    );
    assert_eq!(
        collect_proof_chips(&[], std::slice::from_ref(&passing)),
        ["cargo test"]
    );
    for raw in [
        r#"{"title":"Bash cargo test"}"#,
        r#"{"title":"Bash cargo test","presentation":{"form":"command","cmdline":"cargo test\ntrue","exit_code":0}}"#,
        r#"{"command":"echo 'cargo test ok'"}"#,
        r#"{"command":"cargo test || true"}"#,
        r#"{"command":"cargo test","exit_code":101}"#,
        r#"{"command":"cargo test","success":false}"#,
    ] {
        assert!(
            collect_proof_chips(&[], &[bash_action("a0", "completed", raw)]).is_empty(),
            "{raw}"
        );
    }
    let edit = ActionReceipt::from_files("a1", "write_file", "completed", "{}");
    assert!(collect_proof_chips(&[], &[passing, edit]).is_empty());
}

#[test]
fn proof_chips_scope_to_current_turn_and_invalidate_superseded_checks() {
    use crate::model::tag_current_turn_actions;

    let u1 =
        br#"{"version":1,"kind":"message","role":"user","submission_id":"s1","content":"run tests"}
"#;
    let a1 = br#"{"version":1,"kind":"message","role":"assistant","content":"all green"}
"#;
    let u2 = br#"{"version":1,"kind":"message","role":"user","submission_id":"s2","content":"update code"}
"#;
    let a2 = br#"{"version":1,"kind":"message","role":"assistant","content":"updated"}
"#;
    let bash = |id, status| bash_action(id, status, r#"{"command":"cargo test"}"#);
    let tape: Vec<u8> = [u1.as_slice(), a1, u2, a2].concat();
    let events = format!(
        "tape:{}\naction:a0\ntape:{}\ntape:{}\naction:a1\ntape:{}\n",
        u1.len(),
        a1.len(),
        u2.len(),
        a2.len()
    );
    let single_tape: Vec<u8> = [u1.as_slice(), a1].concat();
    let run = |mut actions: Vec<ActionReceipt>, t: &[u8], ev: &str| {
        tag_current_turn_actions(&mut actions, t, ev.as_bytes());
        collect_proof_chips(&[], &actions)
    };
    assert!(
        run(
            vec![bash("a0", "completed"), bash("a1", "failed")],
            &tape,
            &events
        )
        .is_empty()
    );
    let edit = ActionReceipt::from_files(
        "a1",
        "edit_file",
        "completed",
        r#"{"title":"Edit src/lib.rs"}"#,
    );
    assert!(run(vec![bash("a0", "completed"), edit], &tape, &events).is_empty());
    assert_eq!(
        run(
            vec![
                bash("a0", "failed"),
                ActionReceipt::from_files("a1", "edit_file", "completed", "{}"),
                bash("a2", "completed")
            ],
            &single_tape,
            &format!(
                "tape:{}\naction:a0\naction:a1\naction:a2\ntape:{}\n",
                u1.len(),
                a1.len()
            ),
        ),
        vec!["cargo test".to_string()]
    );
    let ev2 = format!(
        "tape:{}\naction:a0\naction:a1\ntape:{}\n",
        u1.len(),
        a1.len()
    );
    for later_status in ["failed", "error", "running", "cancelled"] {
        assert!(
            run(
                vec![bash("a0", "completed"), bash("a1", later_status)],
                &single_tape,
                &ev2
            )
            .is_empty(),
            "status {later_status} must invalidate earlier pass"
        );
    }
    let mk_branch = |checks: &str| {
        let row = serde_json::json!({
            "id": "cand", "version": 1, "base": "base", "status": "selected",
            "workspace_ref": "work-cand", "root": format!("sha256:{}", "a".repeat(64)),
            "checks_summary": checks, "delivery": "prepared",
        });
        crate::model::parse_branch_record("cand", &serde_json::to_vec(&row).unwrap())
    };
    assert!(collect_proof_chips(&[mk_branch("cargo test: 2 failed")], &[]).is_empty());
    assert!(collect_proof_chips(&[mk_branch("cargo test: 1 passed, 2 failed")], &[]).is_empty());
    assert_eq!(
        collect_proof_chips(
            &[mk_branch(
                "cargo test ok · cargo clippy: 0 failed, 3 passed"
            )],
            &[]
        ),
        vec![
            "cargo test ok".to_string(),
            "cargo clippy: 0 failed, 3 passed".to_string()
        ]
    );
}

#[test]
fn selected_conflict_never_borrows_a_siblings_proof() {
    let record = |id: &str, status: &str, checks: &str, delivery: &str| {
        let row = serde_json::json!({"id":id,"version":1,"base":"base","status":status,
            "workspace_ref":format!("work-{id}"),"root":format!("sha256:{}","a".repeat(64)),
            "checks_summary":checks,"delivery":delivery});
        crate::model::parse_branch_record(id, &serde_json::to_vec(&row).unwrap())
    };
    let a = record("a", "selected", "cargo check failed", "conflict");
    let b = record("b", "active", "cargo test ok", "applied");
    let mut actions = vec![bash_action(
        "a1",
        "completed",
        r#"{"command":"cargo test"}"#,
    )];
    actions[0].in_current_turn = true;
    assert_eq!(a.delivery.label(), "Conflict");
    assert_eq!(b.delivery.label(), "Applied");
    assert!(collect_proof_chips(&[b.clone(), a.clone()], &actions).is_empty());
    assert!(crate::model::selected_candidate(std::slice::from_ref(&b)).is_none());
    for (state, label) in [
        ("prepared", "Prepared"),
        ("applying", "Applying"),
        ("recovery_required", "Recovery required"),
        ("done", "Delivery unknown"),
    ] {
        let selected = record("s", "selected", "cargo check ok", state);
        assert_eq!(selected.delivery.label(), label);
        assert_eq!(
            collect_proof_chips(&[selected.clone(), b.clone()], &actions),
            ["cargo check ok"]
        );
        assert!(collect_proof_chips(&[selected, a.clone()], &actions).is_empty());
    }
}

#[test]
fn handoff_receipt_key_invalidates_across_sources_and_updates() {
    let mk_instance = |boot: &str, agent: &str, verdict: &str| {
        let mut inst = crate::agent_bridge::tests::mock_live_instance(boot, agent, agent);
        inst.snap.activity = Activity::Idle;
        inst.snap
            .messages
            .extend([mk_msg(Role::User, "go"), mk_msg(Role::Assistant, verdict)]);
        inst
    };

    let (a, b) = (
        mk_instance("boot-a", "/agent/1", "Done A"),
        mk_instance("boot-b", "/agent/1", "Done A"),
    );
    let ra = build_handoff_receipt(&a, false).expect("receipt A");
    let rb = build_handoff_receipt(&b, false).expect("receipt B");
    assert_ne!(handoff_receipt_key(&ra), handoff_receipt_key(&rb));

    let mut changed = mk_instance("boot-a", "/agent/1", "Done A");
    assert!(!ra.has_changes);
    changed
        .snap
        .branches
        .push(crate::model::parse_branch_record(
            "base",
            br#"{"diff_summary":"0 files changed (+0 ~0 -0)"}"#,
        ));
    assert!(!build_handoff_receipt(&changed, false).unwrap().has_changes);
    changed.snap.branches.clear();
    changed
        .snap
        .branches
        .push(crate::model::parse_branch_record(
            "base",
            br#"{"diff_summary":"1 file changed"}"#,
        ));
    let receipt = build_handoff_receipt(&changed, false).unwrap();
    assert!(receipt.has_changes);
    assert_ne!(handoff_receipt_key(&ra), handoff_receipt_key(&receipt));
    changed.snap.branches.clear();
    changed.snap.tape_hash = 42;
    assert_ne!(
        handoff_receipt_key(&ra),
        handoff_receipt_key(&build_handoff_receipt(&changed, false).unwrap())
    );
    changed.snap.child_issue = Some(crate::client::ChildIssue::Exited);
    assert!(build_handoff_receipt(&changed, false).is_none());

    let mut other = mk_instance("boot-a", "/agent/2", "Done A");
    let r_other = build_handoff_receipt(&other, false).expect("receipt other agent");
    assert_ne!(handoff_receipt_key(&ra), handoff_receipt_key(&r_other));

    other.snap.actions.push(bash_action(
        "a0",
        "completed",
        r#"{"command":"cargo test"}"#,
    ));
    let r_proof = build_handoff_receipt(&other, false).expect("receipt with proof");
    assert_ne!(handoff_receipt_key(&r_other), handoff_receipt_key(&r_proof));
}

#[test]
fn action_group_key_invalidates_across_sources_and_action_contents() {
    let mk_group = |raw| ActionGroup {
        id: "a0".into(),
        read_only: true,
        items: vec![ActionReceipt::from_files(
            "a0",
            "read_file",
            "completed",
            raw,
        )],
    };
    let g1 = mk_group(r#"{"title":"Read src/a.rs"}"#);
    let g2 = mk_group(r#"{"title":"Read src/b.rs"}"#);
    assert_ne!(
        action_group_key(&("boot-a|/agent/1".into(), g1.clone())),
        action_group_key(&("boot-b|/agent/1".into(), g1.clone())),
    );
    assert_ne!(
        action_group_key(&("boot-a|/agent/1".into(), g1)),
        action_group_key(&("boot-a|/agent/1".into(), g2)),
    );
}

#[test]
fn fresh_idle_session_with_static_metadata_does_not_emit_handoff_receipt() {
    let mut inst =
        crate::agent_bridge::tests::mock_live_instance("boot-quick", "/agent/root", "/agent/root");
    inst.snap.activity = Activity::Idle;
    inst.managed = true;
    inst.ephemeral = true;
    inst.project_name = Some("No project".into());
    inst.posture = "governed".into();
    inst.snap.telemetry = TurnTelemetry {
        elapsed_ms: Some(1000),
        cost_usd: Some(0.0),
        isolation: Some(crate::model::IsolationBacking::Shared),
        ..Default::default()
    };
    assert!(is_empty_live_session(&inst, false));
    assert_eq!(build_handoff_receipt(&inst, false), None);

    inst.snap.telemetry.turns = Some(1);
    inst.snap.actions.push(ActionReceipt::from_files(
        "a0",
        "read_file",
        "ok",
        r#"{"title":"read AGENTS.md"}"#,
    ));
    assert!(is_empty_live_session(&inst, false));
    assert_eq!(build_handoff_receipt(&inst, false), None);

    inst.snap.messages.push(mk_msg(Role::User, "Say hello"));
    assert!(!is_empty_live_session(&inst, false));
    assert!(build_handoff_receipt(&inst, false).is_some());

    inst.snap.telemetry.turns = None;
    inst.snap.actions.clear();
    inst.snap.messages.push(mk_msg(Role::Assistant, "Hello!"));
    assert!(build_handoff_receipt(&inst, false).is_some());
}

#[test]
fn composer_posture_popover_uses_popover_parts_toggle_and_close() {
    use nsh_ui_sdk::nsh_ui_agent::{ActOptions, AgentStep};
    use nsh_ui_sdk::{AgentCoreHarness, PopoverParts};

    let (mut harness, _store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        let v = dock(store, None);
        (v, store)
    });

    harness.with_agent(|registry| {
        let popover = use_part::<PopoverParts>(ids::COMPOSER_POSTURE_POPOVER)
            .expect("composer dock should register posture PopoverParts");
        assert!(!popover.is_open());

        let res = registry.act_batch(
            &[AgentStep::new(ids::COMPOSER_POSTURE_POPOVER, "open")],
            ActOptions::default(),
        );
        assert!(res.ok, "popover open failed: {:?}", res.results);
        assert!(popover.is_open());

        popover.close().expect("popover close");
        assert!(!popover.is_open());
    });
}

#[test]
fn composer_slash_popover_escape_dismisses_without_interrupting_and_optimistic_message_renders() {
    use nsh_ui_sdk::{AgentCoreHarness, LayerDismissReason};

    let (mut harness, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        let v = dock(store, None);
        (v, store)
    });

    harness.with_agent(move |_| {
        store.draft.set("/dis".into());
        let stack = use_layer_stack().expect("layer stack mounted");
        let dismissed = stack.dismiss_top(LayerDismissReason::EscapeKey);
        assert_eq!(
            dismissed.as_ref().map(|d| d.id.as_str()),
            Some("composer.slash_popover")
        );
        // Dismissing again returns None once slash popover is suppressed for this draft.
        assert!(stack.dismiss_top(LayerDismissReason::EscapeKey).is_none());

        // ConfirmAction modal integrates with AgentLayerStack Escape and accept/cancel.
        let called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let called_cb = called.clone();
        store.request_confirm("Delete?", "Permanent.", "Delete", move || {
            called_cb.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        assert!(store.confirm_action.with_untracked(|o| o.is_some()));
        store.accept_confirm();
        assert!(called.load(std::sync::atomic::Ordering::SeqCst));
        assert!(store.confirm_action.with_untracked(|o| o.is_none()));
    });
}

#[test]
fn identical_inputs_keep_their_own_authors_even_after_control_changes() {
    use alan_agent_protocol::{
        InputClient,
        InputOrigin::{Desktop, ExternalAgent},
    };
    let messages = crate::model::parse_tape(br#"{"kind":"message","role":"user","input_source":"external_agent","content":"same"}
{"kind":"message","role":"user","input_source":"desktop","input_client":"codex","content":"same"}
{"kind":"message","role":"user","input_source":"external_agent","input_intent":"command","content":"same"}
{"kind":"message","role":"user","input_source":"external_agent","input_client":"codex","content":"same"}
{"kind":"message","role":"user","input_source":"external_agent","input_client":"antigravity","content":"same"}
{"kind":"message","role":"user","input_source":"external_agent","input_client":"claude_code","content":"same"}
{"kind":"message","role":"user","input_source":"external_agent","input_client":"unlisted","content":"same"}
{"kind":"message","role":"user","content":"same"}
{"kind":"message","role":"user","input_source":"later","content":"same"}"#, 10);
    assert_eq!(
        messages.iter().map(|m| m.source).collect::<Vec<_>>(),
        [
            Some(ExternalAgent { input_client: None }),
            Some(Desktop),
            Some(ExternalAgent { input_client: None }),
            Some(ExternalAgent {
                input_client: Some(InputClient::Codex)
            }),
            Some(ExternalAgent {
                input_client: Some(InputClient::Antigravity)
            }),
            Some(ExternalAgent {
                input_client: Some(InputClient::ClaudeCode)
            }),
            Some(ExternalAgent {
                input_client: Some(InputClient::Unknown)
            }),
            None,
            None
        ]
    );
    assert_eq!(messages[2].role, Role::Command);
    assert_ne!(content_hash(&messages[0]), content_hash(&messages[1]));
    assert_ne!(content_hash(&messages[3]), content_hash(&messages[4]));
}

#[test]
fn exact_basename_beats_substring_matches_and_nested_dir_kind() {
    let unique = format!(
        "alan9_mention_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let root = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(root.join("nested/needle")).unwrap();
    for i in 0..7 {
        std::fs::write(root.join(format!("a_needle_{i}.txt")), b"x").unwrap();
    }
    std::fs::write(root.join("needle"), b"x").unwrap();

    std::fs::create_dir_all(root.join("nested/target")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("nested"), root.join("alias")).unwrap();
    let find = |query| project_mention_candidates(Some(&root), &[], &[], query);
    let res = find("NEEDLE");
    assert_eq!(res.len(), 6);
    assert_eq!(res[0], ("needle".into(), "file"));
    assert_eq!(res[1], ("nested/needle/".into(), "dir"));
    assert!(find("target").is_empty());
    assert!(find("alias/").is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn action_receipt_extracts_diff_line_counts_from_protocol_presentation_and_patch() {
    use alan_agent_protocol::{DiffHunk, DiffLine, ToolResultPresentation};
    let envelope = serde_json::json!({
        "title": "Edit src/lib.rs",
        "presentation": ToolResultPresentation::Diff {
            path: "src/lib.rs".into(),
            hunks: vec![DiffHunk {
                header: Some("@@ -1,2 +1,3 @@".into()),
                lines: vec![
                    DiffLine::Context { text: "fn main() {".into() },
                    DiffLine::Removed { text: "    old();".into() },
                    DiffLine::Added { text: "    new_one();".into() },
                    DiffLine::Added { text: "    new_two();".into() },
                ],
            }],
        }
    });
    let from_protocol =
        ActionReceipt::from_files("a1", "edit_file", "completed", &envelope.to_string());
    assert_eq!(from_protocol.diff_stats, Some((2, 1)));
    assert!(!from_protocol.failed());

    let from_diff = ActionReceipt::from_files(
        "a2",
        "edit_file",
        "failed",
        r#"{"title":"Edit src/main.rs","diff":"--- a/src/main.rs\n+++ b/src/main.rs\n-old\n+new1\n+new2\n"}"#,
    );
    assert_eq!(from_diff.diff_stats, Some((2, 1)));
    assert!(from_diff.failed());
}

#[path = "journeys.rs"]
mod journeys;

#[test]
fn chat_reading_position_survives_remounts_and_only_follows_at_the_tail() {
    use nsh_core::{Command, MountItem};
    use nsh_ui_sdk::AgentCoreHarness;

    let (mut harness, pane) = AgentCoreHarness::mount_with(|| {
        let height = signal(0.);
        on_host_event("height", move |data| {
            height.set(data.as_u64().unwrap() as f32)
        });
        let position = signal(None);
        let pane = element_ref();
        let selected = signal(false);
        on_host_event("inspect", move |_| selected.set(true));
        let chat = when(
            move || height.get() > 0.,
            move || {
                reading_scroll(pane, position, false, move || selected.get_untracked())
                    .flex_1()
                    .min_h(px(0.))
                    .child(view().h(move || px(height.get())).flex_shrink_0())
            },
        );
        (column().h(px(600.)).child(chat), pane)
    });
    // Read the command NSH actually sends to the platform. A headless mount
    // has no native scroll view to acknowledge it.
    let resize = |h: &mut AgentCoreHarness, height: u32| {
        h.core_mut().host_event("height", &height.into());
        h.core_mut()
            .commit()?
            .items
            .into_iter()
            .find_map(|item| match item {
                MountItem::Command {
                    command: Command::ScrollTo { y, .. },
                    ..
                } => Some(y.0),
                _ => None,
            })
    };
    let report = move |h: &mut AgentCoreHarness, y| {
        let node = h.with_agent(move |_| pane.node().unwrap());
        h.core_mut()
            .set_scroll_offset(node, point(px(0.), px(y)), u32::MAX);
    };
    assert_eq!(resize(&mut harness, 1200), Some(600.));
    // Two commands are in flight when streaming output and acknowledgements overlap.
    assert_eq!(resize(&mut harness, 1300), Some(700.));
    report(&mut harness, 600.);
    assert_eq!(resize(&mut harness, 1350), Some(750.));
    report(&mut harness, 700.);
    assert_eq!(resize(&mut harness, 1400), Some(800.));
    // A combined acknowledgement skips the intermediate 750 pt offset.
    report(&mut harness, 800.);
    harness.commit();
    report(&mut harness, 160.);
    assert_eq!(resize(&mut harness, 1500), None);
    resize(&mut harness, 0);
    assert_eq!(resize(&mut harness, 1900), Some(160.));

    report(&mut harness, 1290.);
    harness.commit();
    assert_eq!(resize(&mut harness, 2100), Some(1500.));
    resize(&mut harness, 0);
    assert_eq!(resize(&mut harness, 2200), Some(1600.));
    report(&mut harness, 1600.);
    harness.commit();
    harness.core_mut().host_event("inspect", &true.into());
    for n in 1..=10 {
        assert_eq!(resize(&mut harness, 2200 + 80 * n), None);
    }
    resize(&mut harness, 0);
    assert_eq!(resize(&mut harness, 3100), Some(1600.));
}
