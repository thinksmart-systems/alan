use super::floating_ask::{
    ASK_CONTROL_ID, CONTENT_TOP_PAD, DESTINATIONS_CONTROL_ID, EDGE_MARGIN, GUTTER_WIDTH,
    LINE_HEIGHT, PILL_HEIGHT, VerticalAnchor, ViewportMetrics, compute_picker_placement,
    compute_pill_placement, estimate_pill_width, floating_ask_label,
};
use super::*;
use crate::agent_bridge::tests::mock_live_instance;
use nsh_ui_sdk::AgentCoreHarness;
use nsh_ui_sdk::nsh_ui_agent::{AgentComponent, AgentSnapshotOptions, AgentStep};
use serde_json::{Value, json};

fn snapshot_control(h: &mut AgentCoreHarness, id: &str) -> Option<AgentComponent> {
    h.snapshot(AgentSnapshotOptions {
        include_off_page: Some(true),
        ..Default::default()
    })
    .into_iter()
    .find(|c| c.state.get("id").and_then(Value::as_str) == Some(id))
}

fn setup_files_workbench() -> (AgentCoreHarness, Store) {
    let (mut h, store) = AgentCoreHarness::mount_with(|| {
        let s = Store::new();
        crate::desktop::install(s);
        (crate::workbench_root(s), s)
    });
    h.with_agent(move |_| {
        let mut a = mock_live_instance("a", "/agent/8", "/agent/8");
        a.snap.processes = [8, 9]
            .map(|pid| crate::model::ProcessNode {
                pid,
                agent_path: format!("/agent/{pid}"),
                parent_pid: None,
                status: "running".into(),
                title: format!("Agent {pid}"),
            })
            .into();
        store
            .instances
            .set(vec![a, mock_live_instance("b", "/agent/8", "/agent/8")]);
        store.select_instance("a");
    });
    (h, store)
}

#[test]
fn namespace_reference_returns_to_the_original_draft_without_submitting() {
    let (mut h, store) = AgentCoreHarness::mount_with(|| {
        let s = Store::new();
        crate::desktop::install(s);
        (crate::workbench_root(s), s)
    });
    h.with_agent(move |_| {
        let mut a = mock_live_instance("a", "/agent/8", "/agent/8");
        a.snap.processes = [8, 9]
            .map(|pid| crate::model::ProcessNode {
                pid,
                agent_path: format!("/agent/{pid}"),
                parent_pid: None,
                status: "running".into(),
                title: format!("Agent {pid}"),
            })
            .into();
        store
            .instances
            .set(vec![a, mock_live_instance("b", "/agent/8", "/agent/8")]);
        store.select_instance("a");
    });
    h.with_agent(move |_| {
        store.draft.set("Explain".into());
        store.browse_active("/mnt/work");
        let page = store.desktop.board.with_untracked(|b| b.active);
        store.open_tile(Target::Agent("a".into(), "/agent/9".into()), false);
        assert_eq!(
            store.active_target(),
            Some(Target::Agent("a".into(), "/agent/9".into()))
        );
        store.browse_from(page, "a".into(), "/mnt/work/lib.sh".into());
        store.apply_page(
            "a".into(),
            2,
            PageContent::File(FsPreview {
                path: "/mnt/work/lib.sh".into(),
                content: "one\ntwo\nthree".into(),
                truncated: false,
            }),
        );
        store.desktop.pages.update(|m| {
            if let Some(p) = m.get_mut("a") {
                p.lines = Some((3, 2));
            }
        });
    });
    h.with_agent(move |_| {
        store.palette_open.set(true);
        store.ask_alan();
        assert!(store.draft.get().is_empty()); // The second Agent has its own draft.
        store.palette_open.set(false);
        store.select_instance("b");
    });
    h.with_agent(move |_| {
        store.draft.set("Unrelated".into());
        store.open_tile(Target::Namespace("a".into()), false);
    });
    let mut rx = h.with_agent(move |_| store.record_intents());
    let mut answer = |paths: &[&str]| {
        let (key, path, reply) = loop {
            match rx.try_recv().unwrap() {
                Intent::FocusAgent { .. } => continue,
                Intent::ReferenceTargets {
                    key, path, reply, ..
                } => break (key, path, reply),
                other => panic!("unexpected operation: {other:?}"),
            }
        };
        assert_eq!((key.as_str(), path.as_str()), ("a", "/mnt/work/lib.sh"));
        reply
            .send(paths.iter().map(|p| p.to_string()).collect())
            .unwrap();
    };
    h.with_agent(move |_| store.ask_alan());
    answer(&["/agent/8"]);
    h.flush_tasks();
    h.with_agent(move |_| {
        assert_eq!(
            store.active_target(),
            Some(Target::Agent("a".into(), "/agent/8".into()))
        );
        assert_eq!(store.draft.get(), "Explain");
        let scope8 = crate::canvas::target_scope_key(&Target::Agent("a".into(), "/agent/8".into()));
        assert_eq!(
            store
                .composer_chips
                .with(|c| c.compose_payload(&scope8, &store.draft.get())),
            "Explain @/mnt/work/lib.sh:2-3"
        );
        store.draft.set("!echo".into());
        store.open_tile(Target::Namespace("a".into()), false);
        store.ask_alan();
    });
    answer(&["/agent/8"]);
    h.flush_tasks();
    h.with_agent(move |_| {
        assert_eq!(store.draft.get(), "!echo");
        store.add_reference("a", Some(Target::Agent("a".into(), "/agent/9".into())));
    });
    answer(&["/agent/8"]);
    h.flush_tasks();
    h.with_agent(move |_| {
        assert!(store.stage_obscured());
        store.add_reference("a", Some(Target::Agent("a".into(), "/agent/9".into())));
    });
    answer(&["/agent/9"]);
    h.flush_tasks();
    h.with_agent(move |_| {
        assert_eq!(
            store.active_target(),
            Some(Target::Agent("a".into(), "/agent/9".into()))
        );
        assert_eq!(store.draft.get(), "");
        let scope9 = crate::canvas::target_scope_key(&Target::Agent("a".into(), "/agent/9".into()));
        assert_eq!(
            store
                .composer_chips
                .with(|c| c.compose_payload(&scope9, &store.draft.get())),
            "@/mnt/work/lib.sh:2-3"
        );
        store.open_tile(Target::Namespace("a".into()), false);
        store.add_reference("a", None);
        assert!(matches!(store.active_target(), Some(Target::Blank(_))));
        let id = store.desktop.board.with_untracked(|b| b.active.unwrap());
        let draft_scope = crate::canvas::draft_scope_key(id);
        assert_eq!(
            store
                .composer_chips
                .with(|c| c.compose_payload(&draft_scope, "")),
            "@/mnt/work/lib.sh:2-3"
        );
        assert!(store.stage_obscured());
        store.select_instance("b");
    });
    h.with_agent(move |_| assert_eq!(store.draft.get(), "Unrelated"));
    assert!(
        std::iter::from_fn(|| rx.try_recv().ok()).all(|i| matches!(i, Intent::FocusAgent { .. }))
    );
}

#[test]
fn floating_ask_pill_tracks_line_selection_deselection_and_error_fallback() {
    let (mut h, store) = setup_files_workbench();
    let sample_content = (1..=30)
        .map(|n| format!("let line_{n} = {n};"))
        .collect::<Vec<_>>()
        .join("\n");

    h.with_agent(move |_| {
        store.browse_active("/mnt/work/app.rs");
        store.apply_page(
            "a".into(),
            1,
            PageContent::File(FsPreview {
                path: "/mnt/work/app.rs".into(),
                content: sample_content,
                truncated: false,
            }),
        );
    });
    h.flush_tasks();

    // Without selected lines, floating pill stays hidden while file remains referenceable.
    let ask = snapshot_control(&mut h, ASK_CONTROL_ID);
    assert!(
        ask.is_some(),
        "Ask Alan control should mount for file preview"
    );
    if let Some(comp) = ask {
        assert_eq!(comp.label.as_deref(), Some("Ask Alan"));
        assert_eq!(comp.state.get("floating_visible"), Some(&json!(false)));
        assert_eq!(comp.state.get("lines"), Some(&Value::Null));
        assert_eq!(
            comp.state.get("reference"),
            Some(&json!("@/mnt/work/app.rs"))
        );
    }

    // Selecting line 12 surfaces the floating pill with L12 label.
    h.with_agent(move |_| {
        store.desktop.pages.update(|m| {
            if let Some(p) = m.get_mut("a") {
                p.lines = Some((12, 12));
            }
        });
    });
    h.flush_tasks();
    assert_eq!(floating_ask_label(Some("L12")), "Ask Alan L12");
    if let Some(comp) = snapshot_control(&mut h, ASK_CONTROL_ID) {
        assert_eq!(comp.state.get("floating_visible"), Some(&json!(true)));
        assert_eq!(comp.state.get("lines"), Some(&json!("L12")));
        assert_eq!(
            comp.state.get("reference"),
            Some(&json!("@/mnt/work/app.rs:12"))
        );
    } else {
        panic!("Ask Alan control missing after selecting line 12");
    }

    // Extending selection via Shift-click range updates the pill to L12–20.
    h.with_agent(move |_| {
        store.desktop.pages.update(|m| {
            if let Some(p) = m.get_mut("a") {
                p.lines = Some((12, 20));
            }
        });
    });
    h.flush_tasks();
    if let Some(comp) = snapshot_control(&mut h, ASK_CONTROL_ID) {
        assert_eq!(comp.state.get("floating_visible"), Some(&json!(true)));
        assert_eq!(comp.state.get("lines"), Some(&json!("L12–20")));
        assert_eq!(
            comp.state.get("reference"),
            Some(&json!("@/mnt/work/app.rs:12-20"))
        );
    } else {
        panic!("Ask Alan control missing after selecting line range");
    }

    // Opening destination picker and then deselecting clears both pill visibility and picker.
    let open_res =
        h.act(&[AgentStep::new(DESTINATIONS_CONTROL_ID, "setOpen").with_args(vec![json!(true)])]);
    assert!(open_res.first().is_some_and(|r| r.ok));
    if let Some(dest) = snapshot_control(&mut h, DESTINATIONS_CONTROL_ID) {
        assert_eq!(dest.state.get("open"), Some(&json!(true)));
    } else {
        panic!("Ask Alan destinations control missing");
    }

    h.with_agent(move |_| {
        store.desktop.pages.update(|m| {
            if let Some(p) = m.get_mut("a") {
                p.lines = None;
            }
        });
    });
    h.flush_tasks();
    if let Some(comp) = snapshot_control(&mut h, ASK_CONTROL_ID) {
        assert_eq!(comp.state.get("floating_visible"), Some(&json!(false)));
        assert_eq!(comp.state.get("lines"), Some(&Value::Null));
    } else {
        panic!("Ask Alan control missing after deselect");
    }
    if let Some(dest) = snapshot_control(&mut h, DESTINATIONS_CONTROL_ID) {
        assert_eq!(dest.state.get("open"), Some(&json!(false)));
    } else {
        panic!("Ask Alan destinations control missing after deselect");
    }

    // Error-with-lines fallback still exposes the contextual Ask Alan pill with its line label.
    h.with_agent(move |_| {
        store.browse_location("a", "/mnt/work/secret.rs", 42);
        store.apply_page(
            "a".into(),
            2,
            PageContent::Error("Permission denied".into()),
        );
    });
    h.flush_tasks();
    if let Some(comp) = snapshot_control(&mut h, ASK_CONTROL_ID) {
        assert_eq!(comp.state.get("floating_visible"), Some(&json!(true)));
        assert_eq!(comp.state.get("from_error"), Some(&json!(true)));
        assert_eq!(comp.state.get("lines"), Some(&json!("L42")));
        assert_eq!(
            comp.state.get("reference"),
            Some(&json!("@/mnt/work/secret.rs:42"))
        );
    } else {
        panic!("Ask Alan control missing in error-with-lines fallback");
    }
}

#[test]
fn floating_ask_destination_picker_opens_dismisses_on_escape_and_inserts_reference() {
    let (mut h, store) = setup_files_workbench();
    h.with_agent(move |_| {
        store.draft.set("Explain".into());
        store.browse_active("/mnt/work/lib.sh");
        store.apply_page(
            "a".into(),
            1,
            PageContent::File(FsPreview {
                path: "/mnt/work/lib.sh".into(),
                content: "one\ntwo\nthree\nfour".into(),
                truncated: false,
            }),
        );
        store.desktop.pages.update(|m| {
            if let Some(p) = m.get_mut("a") {
                p.lines = Some((2, 3));
            }
        });
    });
    h.flush_tasks();

    let mut rx = h.with_agent(move |_| store.record_intents());
    let mut answer_targets = |paths: &[&str]| {
        let mut replied = false;
        while let Ok(intent) = rx.try_recv() {
            match intent {
                Intent::FocusAgent { .. } => continue,
                Intent::ObserveAgents { key, open } => {
                    assert_eq!(key, "a");
                    assert_eq!(open.len(), 2);
                    assert!(
                        open.iter()
                            .all(|(path, _)| matches!(path.as_str(), "/agent/8" | "/agent/9"))
                    );
                }
                Intent::ReferenceTargets {
                    key, path, reply, ..
                } => {
                    assert_eq!((key.as_str(), path.as_str()), ("a", "/mnt/work/lib.sh"));
                    let _ = reply.send(paths.iter().map(|p| (*p).to_owned()).collect());
                    replied = true;
                    break;
                }
                other => panic!("unexpected intent: {other:?}"),
            }
        }
        assert!(replied, "expected ReferenceTargets intent");
    };

    // Opening destination picker via the disclosure control fetches eligible targets.
    let res =
        h.act(&[AgentStep::new(DESTINATIONS_CONTROL_ID, "setOpen").with_args(vec![json!(true)])]);
    assert!(res.first().is_some_and(|r| r.ok));
    h.flush_tasks();
    answer_targets(&["/agent/8", "/agent/9"]);
    h.flush_tasks();

    if let Some(dest) = snapshot_control(&mut h, DESTINATIONS_CONTROL_ID) {
        assert_eq!(dest.state.get("open"), Some(&json!(true)));
        assert_eq!(dest.state.get("lines"), Some(&json!("L2–3")));
    } else {
        panic!("destination disclosure should be registered while Files tile is active");
    }

    // Escape dismisses the anchored destination picker cleanly via AgentLayerStack.
    h.with_agent(move |_| crate::handle_escape(store));
    h.flush_tasks();
    if let Some(dest) = snapshot_control(&mut h, DESTINATIONS_CONTROL_ID) {
        assert_eq!(dest.state.get("open"), Some(&json!(false)));
    } else {
        panic!("destination disclosure should remain registered after Esc");
    }

    // Choosing a peer destination inserts the reference into that peer's draft.
    let res =
        h.act(&[AgentStep::new(DESTINATIONS_CONTROL_ID, "setOpen").with_args(vec![json!(true)])]);
    assert!(res.first().is_some_and(|r| r.ok));
    h.flush_tasks();
    answer_targets(&["/agent/8", "/agent/9"]);
    h.flush_tasks();
    h.with_agent(move |_| {
        store.add_reference("a", Some(Target::Agent("a".into(), "/agent/9".into())));
    });
    answer_targets(&["/agent/9"]);
    h.flush_tasks();
    h.with_agent(move |_| {
        assert_eq!(
            store.active_target(),
            Some(Target::Agent("a".into(), "/agent/9".into()))
        );
        assert_eq!(store.draft.get(), "");
        let scope9 = crate::canvas::target_scope_key(&Target::Agent("a".into(), "/agent/9".into()));
        assert_eq!(
            store
                .composer_chips
                .with(|c| c.compose_payload(&scope9, &store.draft.get())),
            "@/mnt/work/lib.sh:2-3"
        );
        store.open_tile(Target::Namespace("a".into()), false);
    });
    h.flush_tasks();

    // Pressing the floating Ask Alan button inserts the reference into the original draft.
    let press_res = h.act(&[AgentStep::new(ASK_CONTROL_ID, "press")]);
    assert!(press_res.first().is_some_and(|r| r.ok));
    answer_targets(&["/agent/8"]);
    h.flush_tasks();
    h.with_agent(move |_| {
        assert_eq!(
            store.active_target(),
            Some(Target::Agent("a".into(), "/agent/8".into()))
        );
        assert_eq!(store.draft.get(), "Explain");
        let scope8 = crate::canvas::target_scope_key(&Target::Agent("a".into(), "/agent/8".into()));
        assert_eq!(
            store
                .composer_chips
                .with(|c| c.compose_payload(&scope8, &store.draft.get())),
            "Explain @/mnt/work/lib.sh:2-3"
        );
    });
}

#[test]
fn floating_ask_geometry_clamps_to_viewport_flips_above_and_hides_when_scrolled_out() {
    let frames: Vec<(f32, f32)> = (0..40)
        .map(|i| (CONTENT_TOP_PAD + i as f32 * LINE_HEIGHT, LINE_HEIGHT))
        .collect();
    let pill_w = estimate_pill_width("L12–20", "⌘↩");
    let vp = ViewportMetrics {
        width: 520.0,
        height: 400.0,
        scroll_y: 0.0,
    };

    // Normal line 5 places pill right beside the gutter and just beneath line 5.
    let line5_bottom = frames[4].0 + frames[4].1;
    let p_top = compute_pill_placement(vp, &frames, (5, 5), Some(24.0), pill_w, PILL_HEIGHT);
    assert!(p_top.visible);
    assert!(p_top.left >= GUTTER_WIDTH + 10.0);
    assert!(p_top.top > line5_bottom);
    assert!(p_top.top + PILL_HEIGHT <= vp.height - EDGE_MARGIN);

    // Line 18 near the bottom edge flips the pill cleanly above the line so it never clips.
    let line18_top = frames[17].0;
    let p_bottom = compute_pill_placement(vp, &frames, (18, 18), Some(20.0), pill_w, PILL_HEIGHT);
    assert!(p_bottom.visible);
    assert!(p_bottom.top + PILL_HEIGHT < line18_top);
    assert!(p_bottom.top >= EDGE_MARGIN);

    // Narrow preview clamps pill horizontally inside viewport bounds.
    let narrow = ViewportMetrics {
        width: 240.0,
        height: 400.0,
        scroll_y: 0.0,
    };
    let p_narrow = compute_pill_placement(narrow, &frames, (5, 5), Some(24.0), pill_w, PILL_HEIGHT);
    assert!(p_narrow.visible);
    assert!(p_narrow.left >= EDGE_MARGIN);
    assert!(p_narrow.left <= (narrow.width - pill_w - EDGE_MARGIN).max(EDGE_MARGIN));

    // Scrolling the selected range completely out of view hides the floating pill for footer fallback.
    let scrolled_past = ViewportMetrics {
        width: 520.0,
        height: 400.0,
        scroll_y: 300.0,
    };
    let p_hidden = compute_pill_placement(
        scrolled_past,
        &frames,
        (5, 5),
        Some(24.0),
        pill_w,
        PILL_HEIGHT,
    );
    assert!(!p_hidden.visible);

    // Picker opens below the pill when room exists, flips above near bottom, and anchors to bottom on footer fallback.
    let picker_below = compute_picker_placement(vp, p_top, PILL_HEIGHT, false);
    assert!(matches!(picker_below.vertical, VerticalAnchor::Top(y) if y > p_top.top + PILL_HEIGHT));
    assert!(picker_below.left + picker_below.width <= vp.width - EDGE_MARGIN + 0.5);

    let picker_above = compute_picker_placement(vp, p_bottom, PILL_HEIGHT, false);
    assert!(matches!(picker_above.vertical, VerticalAnchor::Bottom(b) if b > EDGE_MARGIN));

    let picker_footer = compute_picker_placement(vp, p_hidden, PILL_HEIGHT, true);
    assert_eq!(picker_footer.vertical, VerticalAnchor::Bottom(EDGE_MARGIN));
}

#[test]
fn picker_placement_tracks_viewport_resize_and_anchor_flip_reactively() {
    use super::floating_ask::{PICKER_PREFERRED_WIDTH, PillPlacement};
    let (mut h, ()) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), ()));
    h.with_agent(|_| {
        let viewport = signal(ViewportMetrics {
            width: 560.0,
            height: 420.0,
            scroll_y: 0.0,
        });
        let pill = signal(PillPlacement {
            left: 260.0,
            top: 120.0,
            visible: true,
        });
        let from_footer = signal(false);
        let picker_placement = computed(move || {
            compute_picker_placement(viewport.get(), pill.get(), PILL_HEIGHT, from_footer.get())
        });

        let wide = picker_placement.get();
        assert_eq!(wide.width, PICKER_PREFERRED_WIDTH);
        assert!(matches!(wide.vertical, VerticalAnchor::Top(_)));
        assert!(wide.left + wide.width <= 560.0 - EDGE_MARGIN + 0.5);

        // Shrinking the tile horizontally while the picker stays open narrows and reclamps it.
        viewport.set(ViewportMetrics {
            width: 260.0,
            height: 420.0,
            scroll_y: 0.0,
        });
        let narrow = picker_placement.get();
        assert!(narrow.width < wide.width);
        assert!(narrow.left + narrow.width <= 260.0 - EDGE_MARGIN + 0.5);

        // Shrinking vertically flips the open picker from below the pill to above it.
        viewport.set(ViewportMetrics {
            width: 260.0,
            height: 220.0,
            scroll_y: 0.0,
        });
        let short = picker_placement.get();
        assert!(matches!(short.vertical, VerticalAnchor::Bottom(_)));
        assert!(short.max_height < wide.max_height);
    });
}
