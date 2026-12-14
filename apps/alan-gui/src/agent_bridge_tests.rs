use super::*;
use crate::cli_bridge::{ProjectCountsDto, ProjectRecordDto, WorkstreamDto};
use crate::host_runner::Posture;
use crate::state::{DrawerTab, SettingsTab, StageTab, ThemeMode};
use nsh_core::element::ParentElement;
use nsh_core::prelude::{ElementRef, element_ref, signal, view};
use nsh_ui_sdk::nsh_ui_agent::{
    AgentSnapshotOptions, AgentStep, ObserveOptions, ObservedChange, REDACTED,
};
use nsh_ui_sdk::{
    AgentCoreHarness, AgentTestHarness, DialogParts, DisclosureParts, InputParts, InputPartsConfig,
    RovingActivation, RovingFocus, RovingFocusOptions, RovingItemOptions, RovingOrientation,
    RovingStep, SelectParts, TabsParts, assert_off_page_auto_reveal, assert_parts_parity,
    use_input_parts, use_part,
};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn with_core_bridge<F>(f: F)
where
    F: FnOnce(&AgentRegistry, Store) + 'static,
{
    let (mut harness, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install_agent_bridge(store);
        (view(), store)
    });
    harness.with_agent(move |registry| {
        f(registry, store);
    });
}

#[test]
fn focus_distinguishes_duplicate_tiles_and_namespace_from_process_selection() {
    with_core_bridge(|registry, store| {
        let focus = || {
            registry
                .snapshot(&AgentSnapshotOptions {
                    include_off_page: Some(true),
                    limit: Some(0),
                    ..Default::default()
                })
                .into_iter()
                .find(|c| c.state.get("id").and_then(Value::as_str) == Some(ids::SESSION_FOCUS))
                .unwrap()
                .state
        };
        assert_eq!(focus()["view"]["kind"], "home");
        store
            .instances
            .set(vec![mock_live_instance("boot", "/agent/8", "/agent/8")]);
        store.open_agent("boot".into(), "/agent/8".into(), false);
        let first = focus()["view"].clone();
        assert_eq!(first["kind"], "agent");
        assert_eq!(first["path"], "/agent/8");
        store.open_agent("boot".into(), "/agent/8".into(), true);
        assert_ne!(focus()["view"]["tile_id"], first["tile_id"]);
        store.browse("boot".into(), "/proc/8".into());
        let current = focus();
        assert_eq!(current["agent_path"], "/agent/8");
        assert_eq!(current["view"]["kind"], "namespace");
        assert_eq!(current["view"]["boot_id"], "boot");
        assert_eq!(current["view"]["path"], "/proc/8");
    });
}

#[test]
fn session_focus_publishes_adr_0066_fields_reactively() {
    with_core_bridge(|registry, store| {
        let snap = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(true),
            limit: Some(0),
            ..Default::default()
        });
        let focus = snap
            .iter()
            .find(|c| c.state.get("id").and_then(Value::as_str) == Some(ids::SESSION_FOCUS))
            .expect("alan.session.focus registered");
        assert_eq!(focus.state.get("link_state"), Some(&json!("unlaunched")));
        assert_eq!(focus.state.get("runtime_dir"), Some(&Value::Null));

        let cand = crate::discovery::Candidate {
            runtime_dir: PathBuf::from("/tmp/alan-runtime-123"),
            status: crate::discovery::HostStatus {
                version: 2,
                local_attachment_protocol_version: 4,
                boot_id: "boot-abc".to_string(),
                pid: 4242,
                readiness: "ready".to_string(),
                socket: PathBuf::from("/tmp/alan-runtime-123/Alan OS/namespace.ap.sock"),
            },
        };
        store.instances.set(vec![crate::state::Instance {
            candidate: cand,
            agent: Some("/agent/root".to_string()),
            focus_epoch: 1,
            link: Link::Live,
            snap: crate::client::Snapshot {
                agent: "/agent/root".into(),
                ..Default::default()
            },
            live: String::new(),
            output_watermark: 0,
            writes: Vec::new(),
            managed: true,
            ephemeral: false,
            project_name: Some("alan".to_string()),
            project_dir: Some(PathBuf::from("/tmp/alan-proj")),
            posture: "governed".to_string(),
        }]);
        store.selected_project.set(Some("proj_alan".to_string()));
        store.focus.set(Some("boot-abc".to_string()));

        let snap2 = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(true),
            limit: Some(0),
            ..Default::default()
        });
        let focus2 = snap2
            .iter()
            .find(|c| c.state.get("id").and_then(Value::as_str) == Some(ids::SESSION_FOCUS))
            .unwrap();
        assert_eq!(focus2.state.get("link_state"), Some(&json!("live")));
        assert_eq!(
            focus2.state.get("runtime_dir"),
            Some(&json!("/tmp/alan-runtime-123"))
        );
        assert_eq!(focus2.state.get("agent_path"), Some(&json!("/agent/root")));
        assert_eq!(focus2.state.get("boot_id"), Some(&json!("boot-abc")));
        assert_eq!(focus2.state.get("project_key"), Some(&json!("proj_alan")));

        store.instances.update(|list| {
            let i = &mut list[0];
            i.agent = Some("/agent/9".into());
            i.snap.agent = "/agent/9".into();
            i.snap.child_issue = Some(crate::client::ChildIssue::Exited);
        });
        let snapshot = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(true),
            limit: Some(0),
            ..Default::default()
        });
        let component = |id: &str| {
            &snapshot
                .iter()
                .find(|c| c.state.get("id") == Some(&json!(id)))
                .unwrap()
                .state
        };
        assert_eq!(component(ids::SESSION_FOCUS)["link_state"], json!("lost"));
        assert_eq!(
            component(ids::SESSION_FOCUS)["agent_path"],
            json!("/agent/9")
        );
        assert_eq!(component(ids::TOPBAR_STATUS)["status"], json!("exited"));
        assert_eq!(store.focused().unwrap().link, Link::Live);
    });
}

#[test]
fn channel_a_enforces_two_phase_confirm_token_on_guarded_controls() {
    with_core_bridge(|registry, store| {
        assert!(!store.settings_open.get_untracked());
        let confirmed = dispatch_confirmed_step(
            registry,
            ids::SETTINGS_POSTURE,
            "setValue",
            vec![json!("smart")],
        );
        assert_eq!(confirmed["ok"], json!(true), "{confirmed}");
        assert_eq!(store.default_posture.get_untracked(), Posture::Smart);

        let challenge = dispatch_external_ipc_request(
            registry,
            &IpcRequest::new(
                "req-1",
                "act",
                json!({
                    "steps": [{
                        "ref": ids::SETTINGS_POSTURE,
                        "action": "setValue",
                        "args": ["trusted"]
                    }]
                }),
            ),
        );
        let result = challenge.result.unwrap();
        assert_eq!(result["ok"], json!(false));
        assert_eq!(
            result["results"][0]["error"],
            json!("confirmation-required")
        );
        let token = result["results"][0]["confirmToken"]
            .as_str()
            .expect("confirmToken minted")
            .to_string();
        assert_eq!(store.default_posture.get_untracked(), Posture::Smart);

        let confirmed = dispatch_external_ipc_request(
            registry,
            &IpcRequest::new(
                "req-2",
                "act",
                json!({
                    "steps": [{
                        "ref": ids::SETTINGS_POSTURE,
                        "action": "setValue",
                        "args": ["trusted"],
                        "confirmToken": token
                    }]
                }),
            ),
        );
        assert_eq!(confirmed.result.unwrap()["ok"], json!(true));
        assert_eq!(store.default_posture.get_untracked(), Posture::Trusted);

        for (id, action, args) in [
            (ids::YIELD_APPROVE, "press", vec![]),
            (ids::YIELD_DENY, "press", vec![]),
            (ids::YIELD_ANSWER, "press", vec![json!("yes")]),
            (ids::STAGE_ROLLBACK, "press", vec![json!(1)]),
            (ids::COMPOSER_SUBMIT, "press", vec![json!("hello")]),
            (ids::MOUNT_CHIP_TOGGLE, "press", vec![json!("/tmp/mnt")]),
            (ids::MOUNT_CHIP_REMOVE, "press", vec![json!("/tmp/mnt")]),
            (ids::SETTINGS_MCP, "enable", vec![json!("fs-mcp")]),
        ] {
            let resp = dispatch_external_ipc_request(
                registry,
                &IpcRequest::new(
                    "chal",
                    "act",
                    json!({ "steps": [{ "ref": id, "action": action, "args": args }] }),
                ),
            );
            assert_eq!(
                resp.result.unwrap()["results"][0]["error"],
                json!("confirmation-required"),
                "expected confirm challenge for {id}"
            );
        }
    });
}

#[test]
fn secret_inputs_redact_values_across_snapshot_query_and_observe() {
    AgentTestHarness::with_setup(
        |_| {
            let secret_sig = signal(String::new());
            let parts = use_input_parts(
                InputPartsConfig::from_signal(
                    "alan.settings.secret_token",
                    "Secret Token",
                    secret_sig,
                )
                .secret(true),
            );
            (secret_sig, parts)
        },
        |registry, (secret_sig, parts)| {
            let events: Arc<Mutex<Vec<ObservedChange>>> = Arc::new(Mutex::new(Vec::new()));
            let events_sink = Arc::clone(&events);
            let _guard = registry.observe(
                move |ev| {
                    events_sink
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(ev.clone());
                },
                ObserveOptions::default(),
            );

            parts.set_value("sk-super-secret-token-123").unwrap();
            assert_eq!(secret_sig.get_untracked(), "sk-super-secret-token-123");

            let snap = registry.snapshot(&AgentSnapshotOptions {
                include_off_page: Some(true),
                limit: Some(0),
                ..Default::default()
            });
            let comp = snap
                .iter()
                .find(|c| c.label.as_deref() == Some("Secret Token"))
                .expect("secret control present");
            assert_eq!(comp.state.get("value"), Some(&json!(REDACTED)));

            let queried = registry.query(&nsh_ui_sdk::nsh_ui_agent::AgentQueryOptions {
                text: Some("Secret Token".to_string()),
                ..Default::default()
            });
            assert_eq!(queried.components.len(), 1);
            assert_eq!(
                queried.components[0].state.get("value"),
                Some(&json!(REDACTED))
            );

            parts.clear().unwrap();
            assert_eq!(secret_sig.get_untracked(), "");

            let recorded = events.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(recorded.len(), 2);
            assert_eq!(recorded[0].previous, json!(REDACTED));
            assert_eq!(recorded[0].value, json!(REDACTED));
            assert_eq!(recorded[1].previous, json!(REDACTED));
            assert_eq!(recorded[1].value, json!(REDACTED));
        },
    );
}

#[test]
fn phase2_parts_parity_across_tabs_select_switch_input_and_status() {
    with_core_bridge(|registry, store| {
        assert_parts_parity(
            registry,
            ids::STAGE_TAB,
            "value",
            || {
                use_part::<TabsParts>(ids::STAGE_TAB)
                    .expect("STAGE_TAB mounted")
                    .select("changes")
                    .unwrap();
            },
            json!("changes"),
            AgentStep::new(ids::STAGE_TAB, "setValue").with_arg(json!("conversation")),
            json!("conversation"),
        );
        assert_eq!(store.stage_tab.get_untracked(), StageTab::Conversation);

        assert_parts_parity(
            registry,
            ids::SETTINGS_THEME,
            "value",
            || {
                use_part::<SelectParts>(ids::SETTINGS_THEME)
                    .expect("SETTINGS_THEME mounted")
                    .select("dark")
                    .unwrap();
            },
            json!("dark"),
            AgentStep::new(ids::SETTINGS_THEME, "setValue").with_arg(json!("system")),
            json!("system"),
        );
        assert_eq!(store.theme.get_untracked(), ThemeMode::System);

        assert_parts_parity(
            registry,
            ids::COMPOSER_DRAFT,
            "value",
            || {
                use_part::<InputParts>(ids::COMPOSER_DRAFT)
                    .expect("COMPOSER_DRAFT mounted")
                    .set_value("hello ui")
                    .unwrap();
            },
            json!("hello ui"),
            AgentStep::new(ids::COMPOSER_DRAFT, "setValue").with_arg(json!("hello agent")),
            json!("hello agent"),
        );
        assert_eq!(store.draft.get_untracked(), "hello agent");

        assert_parts_parity(
            registry,
            ids::YIELD_ANSWER_DRAFT,
            "value",
            || {
                use_part::<InputParts>(ids::YIELD_ANSWER_DRAFT)
                    .expect("YIELD_ANSWER_DRAFT mounted")
                    .set_value("yes ui")
                    .unwrap();
            },
            json!("yes ui"),
            AgentStep::new(ids::YIELD_ANSWER_DRAFT, "setValue").with_arg(json!("yes agent")),
            json!("yes agent"),
        );

        // Reveal Settings to verify SettingsTab parity and status readouts.
        store.open_settings();
        assert_parts_parity(
            registry,
            ids::SETTINGS_TAB,
            "value",
            || {
                use_part::<TabsParts>(ids::SETTINGS_TAB)
                    .expect("SETTINGS_TAB revealed")
                    .select("memory")
                    .unwrap();
            },
            json!("memory"),
            AgentStep::new(ids::SETTINGS_TAB, "setValue").with_arg(json!("mcp")),
            json!("mcp"),
        );
        assert_eq!(store.settings_tab.get_untracked(), SettingsTab::Mcp);

        let snap = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(true),
            limit: Some(0),
            ..Default::default()
        });
        let oled = snap
            .iter()
            .find(|c| resolve_control_id(registry, &c.r#ref).as_deref() == Some(ids::TOPBAR_STATUS))
            .expect("TOPBAR_STATUS status part registered");
        assert_eq!(oled.state.get("status"), Some(&json!("")));

        use_part::<DialogParts>(ids::SETTINGS_OPEN)
            .expect("SETTINGS_OPEN mounted")
            .close();

        assert_parts_parity(
            registry,
            ids::SETTINGS_OPEN,
            "open",
            || {
                use_part::<DialogParts>(ids::SETTINGS_OPEN)
                    .expect("SETTINGS_OPEN mounted")
                    .open();
            },
            json!(true),
            AgentStep::new(ids::SETTINGS_OPEN, "setOpen").with_arg(json!(false)),
            json!(false),
        );
        assert!(!store.settings_open.get_untracked());

        assert_parts_parity(
            registry,
            ids::PALETTE_OPEN,
            "open",
            || {
                use_part::<DialogParts>(ids::PALETTE_OPEN)
                    .expect("PALETTE_OPEN mounted")
                    .open();
            },
            json!(true),
            AgentStep::new(ids::PALETTE_OPEN, "setOpen").with_arg(json!(false)),
            json!(false),
        );
        assert!(!store.palette_open.get_untracked());

        assert_parts_parity(
            registry,
            ids::MOUNT_PICKER_OPEN,
            "open",
            || {
                use_part::<DialogParts>(ids::MOUNT_PICKER_OPEN)
                    .expect("MOUNT_PICKER_OPEN mounted")
                    .open();
            },
            json!(true),
            AgentStep::new(ids::MOUNT_PICKER_OPEN, "setOpen").with_arg(json!(false)),
            json!(false),
        );
        assert!(!store.mount_picker_open.get_untracked());

        store.close_rack_bay();
        assert_parts_parity(
            registry,
            ids::RACK_BAY_OPEN,
            "open",
            || {
                use_part::<DisclosureParts>(ids::RACK_BAY_OPEN)
                    .expect("RACK_BAY_OPEN mounted")
                    .open()
                    .unwrap();
            },
            json!(true),
            AgentStep::new(ids::RACK_BAY_OPEN, "setOpen").with_arg(json!(false)),
            json!(false),
        );
        assert!(!store.rack_bay_open.get_untracked());

        store.close_drawer();
        assert_parts_parity(
            registry,
            ids::INSPECTOR_OPEN,
            "open",
            || {
                use_part::<DisclosureParts>(ids::INSPECTOR_OPEN)
                    .expect("INSPECTOR_OPEN mounted")
                    .open()
                    .unwrap();
            },
            json!(true),
            AgentStep::new(ids::INSPECTOR_OPEN, "setOpen").with_arg(json!(false)),
            json!(false),
        );
        assert!(!store.drawer_open.get_untracked());

        store.open_drawer(DrawerTab::Mnt);
        assert_parts_parity(
            registry,
            ids::INSPECTOR_TAB,
            "value",
            || {
                use_part::<TabsParts>(ids::INSPECTOR_TAB)
                    .expect("INSPECTOR_TAB revealed")
                    .select("files")
                    .unwrap();
            },
            json!("files"),
            AgentStep::new(ids::INSPECTOR_TAB, "setValue").with_arg(json!("context")),
            json!("context"),
        );
        assert_eq!(store.drawer_tab.get_untracked(), DrawerTab::Mnt);
        store.close_drawer();

        let snap_idle = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(true),
            limit: Some(0),
            ..Default::default()
        });
        let oled_idle = snap_idle
            .iter()
            .find(|c| resolve_control_id(registry, &c.r#ref).as_deref() == Some(ids::TOPBAR_STATUS))
            .expect("TOPBAR_STATUS status part registered");
        assert_eq!(oled_idle.state.get("status"), Some(&json!("")));
    });
}

#[test]
fn phase2_off_page_auto_reveal_opens_closed_dialogs_and_disclosures() {
    with_core_bridge(|registry, store| {
        // 1. Settings dialog -> SETTINGS_TAB / SETTINGS_MEMORY_QUERY / SETTINGS_MCP_JSON
        assert!(!store.settings_open.get_untracked());
        assert_off_page_auto_reveal(
            registry,
            ids::SETTINGS_MEMORY_QUERY,
            "setQuery",
            &[json!("tailnet")],
        );
        assert!(store.settings_open.get_untracked());
        assert_eq!(store.memory_query.get_untracked(), "tailnet");
        store.settings_open.set(false);

        // 2. Command Palette -> PALETTE_QUERY combobox
        assert!(!store.palette_open.get_untracked());
        assert_off_page_auto_reveal(registry, ids::PALETTE_QUERY, "setQuery", &[json!("tape")]);
        assert!(store.palette_open.get_untracked());
        assert_eq!(store.palette_query.get_untracked(), "tape");
        store.palette_open.set(false);

        // 3. Host Mount Picker -> MOUNT_PICKER_QUERY combobox
        assert!(!store.mount_picker_open.get_untracked());
        assert_off_page_auto_reveal(
            registry,
            ids::MOUNT_PICKER_QUERY,
            "setQuery",
            &[json!("/tmp")],
        );
        assert!(store.mount_picker_open.get_untracked());
        assert_eq!(store.mount_picker_query.get_untracked(), "/tmp");
        store.close_mount_picker();

        // 4. Right Inspector -> INSPECTOR_TAB & INSPECTOR_FS_PATH
        assert!(!store.drawer_open.get_untracked());
        assert_off_page_auto_reveal(registry, ids::INSPECTOR_TAB, "setValue", &[json!("files")]);
        assert!(store.drawer_open.get_untracked());
        assert_eq!(store.drawer_tab.get_untracked(), DrawerTab::Fs);
        store.close_drawer();

        // 5. Collapsed project agent list + nested `New workstream` 2-hop auto-reveal
        store.close_rack_bay();
        assert!(!store.rack_bay_open.get_untracked());
        assert!(!store.workstream_form_open.get_untracked());
        assert_off_page_auto_reveal(
            registry,
            ids::RACK_WORKSTREAM_NAME,
            "setValue",
            &[json!("api-v2")],
        );
        assert!(store.rack_bay_open.get_untracked());
        assert!(store.workstream_form_open.get_untracked());
        assert_eq!(store.workstream_name.get_untracked(), "api-v2");
        store.workstream_form_open.set(false);
        store.close_rack_bay();

        // 6. StageTab::Tape -> STAGE_TAPE_FILTER
        assert_eq!(store.stage_tab.get_untracked(), StageTab::Conversation);
        assert_off_page_auto_reveal(
            registry,
            ids::STAGE_TAPE_FILTER,
            "setValue",
            &[json!("checkpoints")],
        );
        assert_eq!(store.stage_tab.get_untracked(), StageTab::Tape);
        assert_eq!(
            store.tape_filter.get_untracked(),
            crate::state::TapeFilter::Checkpoints
        );
    });
}

#[test]
fn phase2_agent_layer_stack_dismisses_in_exact_lifo_escape_order() {
    with_core_bridge(|_registry, store| {
        store.confirm_quit.set(true);
        store.mount_picker_open.set(true);
        store.set_open_prompt(Some((
            PathBuf::from("/tmp/alan-proj"),
            crate::host_runner::LaunchMode::Fresh,
            Posture::Governed,
        )));
        store.palette_open.set(true);
        store.settings_open.set(true);
        store.yield_inspect_open.set(true);
        store.open_rack_bay();
        store.stage_tab.set(StageTab::Changes);

        crate::handle_escape(store);
        assert!(!store.confirm_quit.get_untracked());
        assert!(store.mount_picker_open.get_untracked());

        crate::handle_escape(store);
        assert!(!store.mount_picker_open.get_untracked());
        assert!(store.open_prompt.get_untracked().is_some());

        crate::handle_escape(store);
        assert!(store.open_prompt.get_untracked().is_none());
        assert!(store.palette_open.get_untracked());

        crate::handle_escape(store);
        assert!(!store.palette_open.get_untracked());
        assert!(store.settings_open.get_untracked());

        crate::handle_escape(store);
        assert!(!store.settings_open.get_untracked());
        assert!(store.yield_inspect_open.get_untracked());

        crate::handle_escape(store);
        assert!(!store.yield_inspect_open.get_untracked());
        assert_eq!(store.stage_tab.get_untracked(), StageTab::Changes);

        // The sidebar agent list is not a dismissible layer; Escape returns the stage to Chat.
        crate::handle_escape(store);
        assert!(store.rack_bay_open.get_untracked());
        assert_eq!(store.stage_tab.get_untracked(), StageTab::Conversation);
    });
}

#[test]
fn phase2_roving_focus_mounts_rack_and_bay_and_preserves_click_cadence() {
    let sample_project = |key: &str, name: &str| ProjectRecordDto {
        project_key: key.to_string(),
        canonical_root_path: PathBuf::from(format!("/tmp/{name}")),
        grant_ref: None,
        counts: ProjectCountsDto::default(),
        active_non_archived: 1,
        unread_inbox_count: 0,
        streams: vec![WorkstreamDto {
            name: "main".to_string(),
            scope: "root".to_string(),
            persistence: "persistent".to_string(),
            state: "active".to_string(),
            write_mode: "worktree".to_string(),
            worktree_ref: None,
            cron_binding: None,
            updated_at: "2026-12-06T00:00:00Z".to_string(),
        }],
    };

    let (mut harness, store) = AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        install_agent_bridge(store);
        store.projects.set(vec![
            sample_project("proj-a", "Alpha"),
            sample_project("proj-b", "Beta"),
        ]);
        store.select_project("proj-a");
        store.open_rack_bay();
        let tree = view().child(crate::rail::render_sidebar(store));
        (tree, store)
    });
    harness.commit();

    // Verify mouse click cadence semantics remain intact and test RovingFocus navigation:
    // clicking an unselected project selects it and expands its agent list;
    // clicking the selected project toggles the agent list.
    harness.with_agent(move |_| {
        store.close_rack_bay();
        store.select_project_from_rack("proj-b");
        assert_eq!(
            store.selected_project.get_untracked().as_deref(),
            Some("proj-b")
        );
        assert!(store.rack_bay_open.get_untracked());
        store.select_project_from_rack("proj-b");
        assert!(!store.rack_bay_open.get_untracked());

        let rf_top = RovingFocus::new(
            RovingFocusOptions::new()
                .orientation(RovingOrientation::Horizontal)
                .looping(true)
                .activation(RovingActivation::Manual),
        );
        let n1: ElementRef = element_ref();
        let n2: ElementRef = element_ref();
        let _m1 = rf_top.register("proj-a", n1, RovingItemOptions::new().current(true));
        let _m2 = rf_top.register("proj-b", n2, RovingItemOptions::new());
        assert_eq!(rf_top.active_stop().as_deref(), Some("proj-a"));
        assert!(rf_top.handle_key("ArrowRight"));
        assert_eq!(rf_top.focused_key().as_deref(), Some("proj-b"));
        assert!(!rf_top.handle_key("ArrowDown"));

        let rf_bay = RovingFocus::new(
            RovingFocusOptions::new()
                .orientation(RovingOrientation::Both)
                .looping(true)
                .activation(RovingActivation::Manual),
        );
        let c1: ElementRef = element_ref();
        let c2: ElementRef = element_ref();
        let _b1 = rf_bay.register("cart:root", c1, RovingItemOptions::new().current(true));
        let _b2 = rf_bay.register("cart:ws", c2, RovingItemOptions::new());
        assert!(rf_bay.handle_key("ArrowDown"));
        assert_eq!(rf_bay.focused_key().as_deref(), Some("cart:ws"));
        assert!(rf_bay.handle_key("ArrowLeft"));
        assert_eq!(rf_bay.focused_key().as_deref(), Some("cart:root"));
        let _ = RovingStep::First;
    });
}

#[test]
fn yield_confirm_token_rejects_stale_or_missing_request_identity() {
    use crate::model::{PendingRequest, RequestKind};

    with_core_bridge(|registry, store| {
        let mk_req = |id: &str, title: &str| PendingRequest {
            id: id.to_string(),
            raw_kind: "confirmation".to_string(),
            kind: RequestKind::Confirmation,
            title: title.to_string(),
            detail: None,
            reason: None,
            capability: None,
            options: vec!["approve".into(), "reject".into()],
            default_option: Some("approve".into()),
            has_questions: false,
            question: None,
        };
        let mut snap = crate::client::Snapshot {
            agent: "/agent/root".to_string(),
            root_agent: "/agent/root".to_string(),
            requests: vec![mk_req("r1", "Confirm first request")],
            ..Default::default()
        };
        snap.agent = "/agent/root".to_string();

        let cand = crate::discovery::Candidate {
            runtime_dir: PathBuf::from("/tmp/alan-yield-test"),
            status: crate::discovery::HostStatus {
                version: 2,
                local_attachment_protocol_version: 4,
                boot_id: "boot-y1".to_string(),
                pid: 4242,
                readiness: "ready".to_string(),
                socket: PathBuf::from("/tmp/alan-yield-test/Alan OS/namespace.ap.sock"),
            },
        };
        store.instances.set(vec![crate::state::Instance {
            candidate: cand,
            agent: Some("/agent/root".to_string()),
            focus_epoch: 1,
            link: Link::Live,
            snap,
            live: String::new(),
            output_watermark: 0,
            writes: Vec::new(),
            managed: true,
            ephemeral: false,
            project_name: Some("alan".to_string()),
            project_dir: Some(PathBuf::from("/tmp/alan-yield-proj")),
            posture: "governed".to_string(),
        }]);
        store.focus.set(Some("boot-y1".to_string()));

        // Verify YIELD_CURRENT exposes concrete identity fields.
        let snap_controls = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(true),
            limit: Some(0),
            ..Default::default()
        });
        let cur = snap_controls
            .iter()
            .find(|c| c.state.get("id").and_then(Value::as_str) == Some(ids::YIELD_CURRENT))
            .expect("alan.yield.current");
        assert_eq!(cur.state.get("instance_key"), Some(&json!("boot-y1")));
        assert_eq!(cur.state.get("request_id"), Some(&json!("r1")));
        assert_eq!(
            cur.state.get("source"),
            Some(&json!("/agent/root/requests/r1"))
        );

        // Phase 1: mint confirmToken bound strictly to request `r1`.
        let r1_target = json!({
            "instance_key": "boot-y1",
            "agent": "/agent/root",
            "request_id": "r1"
        });
        let challenge = dispatch_external_ipc_request(
            registry,
            &IpcRequest::new(
                "yc-1",
                "act",
                json!({
                    "steps": [{
                        "ref": ids::YIELD_APPROVE,
                        "action": "press",
                        "args": [r1_target.clone()]
                    }]
                }),
            ),
        );
        let token_r1 = challenge.result.unwrap()["results"][0]["confirmToken"]
            .as_str()
            .expect("confirmToken for r1")
            .to_string();

        // Replace `r1` with a different pending yield `r2` before step 2 executes.
        store.instances.update(|list| {
            list[0].snap.requests = vec![mk_req("r2", "Confirm replacement request")];
        });

        let stale_replay = dispatch_external_ipc_request(
            registry,
            &IpcRequest::new(
                "yc-3",
                "act",
                json!({
                    "steps": [{
                        "ref": ids::YIELD_APPROVE,
                        "action": "press",
                        "args": [{
                            "instance_key": "boot-y1",
                            "agent": "/agent/root",
                            "request_id": "r1"
                        }],
                        "confirmToken": token_r1
                    }]
                }),
            ),
        );
        let res = stale_replay.result.unwrap();
        assert_eq!(res["ok"], json!(false));
        let err = res["results"][0]["error"].as_str().unwrap_or("");
        assert!(
            err.contains("stale or unknown yield target"),
            "unexpected error for stale r1 replay: {err}"
        );

        // Calling YIELD_DENY / YIELD_ANSWER without concrete identity also fails even after confirmToken.
        for (id, action, args) in [
            (ids::YIELD_DENY, "press", vec![]),
            (ids::YIELD_ANSWER, "press", vec![json!("yes")]),
        ] {
            let chal = dispatch_external_ipc_request(
                registry,
                &IpcRequest::new(
                    "ym-1",
                    "act",
                    json!({ "steps": [{ "ref": id, "action": action, "args": args.clone() }] }),
                ),
            );
            let tok = chal.result.unwrap()["results"][0]["confirmToken"]
                .as_str()
                .expect("confirmToken")
                .to_string();
            let exec = dispatch_external_ipc_request(
                registry,
                &IpcRequest::new(
                    "ym-2",
                    "act",
                    json!({
                        "steps": [{
                            "ref": id,
                            "action": action,
                            "args": args,
                            "confirmToken": tok
                        }]
                    }),
                ),
            );
            let exec_res = exec.result.unwrap();
            assert_eq!(exec_res["ok"], json!(false));
            assert!(
                exec_res["results"][0]["error"]
                    .as_str()
                    .unwrap_or("")
                    .contains("target identity"),
                "expected target identity error for {id}: {:?}",
                exec_res
            );
        }
    });
}

#[test]
fn palette_query_blocks_guarded_finder_mount_over_agent_ipc() {
    with_core_bridge(|registry, store| {
        let cand = crate::discovery::Candidate {
            runtime_dir: PathBuf::from("/tmp/alan-palette-test"),
            status: crate::discovery::HostStatus {
                version: 2,
                local_attachment_protocol_version: 4,
                boot_id: "boot-pal-1".to_string(),
                pid: 4343,
                readiness: "ready".to_string(),
                socket: PathBuf::from("/tmp/alan-palette-test/Alan OS/namespace.ap.sock"),
            },
        };
        store.instances.set(vec![crate::state::Instance {
            candidate: cand,
            agent: Some("/agent/root".to_string()),
            focus_epoch: 1,
            link: Link::Live,
            snap: crate::client::Snapshot::default(),
            live: String::new(),
            output_watermark: 0,
            writes: Vec::new(),
            managed: true,
            ephemeral: false,
            project_name: Some("alan".to_string()),
            project_dir: Some(PathBuf::from("/tmp/alan-palette-proj")),
            posture: "governed".to_string(),
        }]);
        store.focus.set(Some("boot-pal-1".to_string()));

        let open_res = dispatch_external_ipc_request(
            registry,
            &IpcRequest::new(
                "pal-open",
                "act",
                json!({ "steps": [{ "ref": ids::PALETTE_OPEN, "action": "setOpen", "args": [true] }] }),
            ),
        );
        assert_eq!(open_res.result.unwrap()["ok"], json!(true));
        assert!(store.palette_open.get_untracked());

        // PALETTE_QUERY should not advertise confirmation-guarded aliases over Agent IPC.
        let snap = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(true),
            limit: Some(0),
            ..Default::default()
        });
        let query_ctrl = snap
            .iter()
            .find(|c| resolve_control_id(registry, &c.r#ref).as_deref() == Some(ids::PALETTE_QUERY))
            .expect("alan.palette.query revealed");
        let items = query_ctrl.items.as_deref().unwrap_or_default();
        assert!(
            items.iter().any(|item| item.value == "Stage(Tape)"),
            "expected live Stage(Tape) command in palette items"
        );
        assert!(
            !items.iter().any(|item| item.value == "ToggleMountFinder"),
            "guarded ToggleMountFinder must not be advertised in palette items"
        );

        // Selecting ToggleMountFinder via Agent IPC must fail closed and point to INSPECTOR_FINDER_MOUNT.
        let blocked = dispatch_external_ipc_request(
            registry,
            &IpcRequest::new(
                "pal-mount",
                "act",
                json!({
                    "steps": [{
                        "ref": ids::PALETTE_QUERY,
                        "action": "setValue",
                        "args": ["ToggleMountFinder"]
                    }]
                }),
            ),
        );
        let blocked_res = blocked.result.unwrap();
        assert_eq!(blocked_res["ok"], json!(false));
        assert!(
            blocked_res["results"][0]["error"]
                .as_str()
                .unwrap_or("")
                .contains(ids::INSPECTOR_FINDER_MOUNT),
            "expected guarded control redirect error, got: {:?}",
            blocked_res
        );
        assert!(
            store.palette_open.get_untracked(),
            "palette must stay open when blocked command fails closed"
        );

        // Non-guarded palette commands continue to execute normally over Agent IPC.
        let allowed = dispatch_external_ipc_request(
            registry,
            &IpcRequest::new(
                "pal-stage",
                "act",
                json!({
                    "steps": [{
                        "ref": ids::PALETTE_QUERY,
                        "action": "setValue",
                        "args": ["Stage(Tape)"]
                    }]
                }),
            ),
        );
        assert_eq!(allowed.result.unwrap()["ok"], json!(true));
        assert_eq!(store.stage_tab.get_untracked(), StageTab::Tape);
        assert!(!store.palette_open.get_untracked());
    });
}

fn dispatch_confirmed_step(
    registry: &AgentRegistry,
    id: &str,
    action: &str,
    args: Vec<Value>,
) -> Value {
    confirm_after(registry, id, action, args, || {})
}

fn confirm_after(
    registry: &AgentRegistry,
    id: &str,
    action: &str,
    args: Vec<Value>,
    before_confirmation: impl FnOnce(),
) -> Value {
    let challenge = dispatch_external_ipc_request(
        registry,
        &IpcRequest::new(
            "conf-chal",
            "act",
            json!({ "steps": [{ "ref": id, "action": action, "args": args.clone() }] }),
        ),
    );
    let tok = challenge.result.unwrap()["results"][0]["confirmToken"]
        .as_str()
        .expect("confirmToken minted")
        .to_string();
    before_confirmation();
    dispatch_external_ipc_request(
        registry,
        &IpcRequest::new(
            "conf-exec",
            "act",
            json!({
                "steps": [{
                    "ref": id,
                    "action": action,
                    "args": args,
                    "confirmToken": tok
                }]
            }),
        ),
    )
    .result
    .unwrap()
}

pub(crate) fn mock_live_instance(key: &str, agent: &str, root: &str) -> crate::state::Instance {
    let cand = crate::discovery::Candidate {
        runtime_dir: PathBuf::from(format!("/tmp/alan-test-{key}")),
        status: crate::discovery::HostStatus {
            version: 2,
            local_attachment_protocol_version: 4,
            boot_id: key.to_string(),
            pid: 4400,
            readiness: "ready".to_string(),
            socket: PathBuf::from(format!("/tmp/alan-test-{key}/Alan OS/namespace.ap.sock")),
        },
    };
    let snap = crate::client::Snapshot {
        agent: agent.to_string(),
        root_agent: root.to_string(),
        ..Default::default()
    };
    crate::state::Instance {
        candidate: cand,
        agent: Some(agent.to_string()),
        focus_epoch: 1,
        link: Link::Live,
        snap,
        live: String::new(),
        output_watermark: 0,
        writes: Vec::new(),
        managed: true,
        ephemeral: false,
        project_name: Some("alan".to_string()),
        project_dir: Some(PathBuf::from(format!("/tmp/alan-proj-{key}"))),
        posture: "governed".to_string(),
    }
}

#[test]
fn composer_confirm_token_binds_prompt_destination_and_mounts() {
    with_core_bridge(|registry, store| {
        store.instances.set(vec![
            mock_live_instance("boot-a", "/agent/root", "/agent/root"),
            mock_live_instance("boot-b", "/agent/root", "/agent/root"),
        ]);
        store.focus.set(Some("boot-a".to_string()));
        store.draft.set("decoy ui draft".to_string());
        store.add_mount_chip(PathBuf::from("/tmp/decoy-chip"), true);

        // Missing object payload or bare prompt string must fail closed even after confirmToken.
        for id in [ids::COMPOSER_SUBMIT, ids::COMPOSER_STEER] {
            for args in [vec![], vec![json!("bare prompt")]] {
                let res = dispatch_confirmed_step(registry, id, "press", args);
                assert_eq!(
                    res["ok"],
                    json!(false),
                    "expected failure for {id}: {res:?}"
                );
            }
        }

        // Mint confirmToken bound strictly to `{ prompt, instance_key: "boot-a", agent: "/agent/root", mounts: [] }`.
        let confirmed_payload = json!({
            "prompt": "confirmed work",
            "instance_key": "boot-a",
            "agent": "/agent/root",
            "mounts": []
        });
        let challenge = dispatch_external_ipc_request(
            registry,
            &IpcRequest::new(
                "cmp-chal",
                "act",
                json!({
                    "steps": [{
                        "ref": ids::COMPOSER_SUBMIT,
                        "action": "press",
                        "args": [confirmed_payload.clone()]
                    }]
                }),
            ),
        );
        let tok = challenge.result.unwrap()["results"][0]["confirmToken"]
            .as_str()
            .expect("confirmToken")
            .to_string();

        // While confirmation is pending: overwrite draft via Channel B, switch focus to boot-b,
        // and switch boot-a's active agent to /agent/sub.
        let vp_res = crate::control_ipc::dispatch_viewport_ipc_request(
            registry,
            &IpcRequest::new(
                "vp-draft",
                "act",
                json!({
                    "steps": [{
                        "ref": ids::VIEWPORT_COMPOSER_DRAFT,
                        "action": "setValue",
                        "args": ["hijacked draft via channel B"]
                    }]
                }),
            ),
        );
        assert_eq!(vp_res.result.unwrap()["ok"], json!(true));
        store.focus.set(Some("boot-b".to_string()));
        store.instances.update(|list| {
            if let Some(i) = list.iter_mut().find(|i| i.key() == "boot-a") {
                i.agent = Some("/agent/sub".to_string());
            }
        });

        // Stale agent on boot-a must reject the confirmed execution cleanly.
        let stale_exec = dispatch_external_ipc_request(
            registry,
            &IpcRequest::new(
                "cmp-stale",
                "act",
                json!({
                    "steps": [{
                        "ref": ids::COMPOSER_SUBMIT,
                        "action": "press",
                        "args": [confirmed_payload],
                        "confirmToken": tok
                    }]
                }),
            ),
        );
        let stale_res = stale_exec.result.unwrap();
        assert_eq!(stale_res["ok"], json!(false));
        assert!(
            stale_res["results"][0]["error"]
                .as_str()
                .unwrap_or("")
                .contains("active agent changed"),
            "expected stale agent rejection: {:?}",
            stale_res
        );

        // Restore boot-a agent to /agent/root while keeping focus on boot-b and decoy draft/mounts:
        // fresh confirmed submit succeeds without consuming or touching mutable UI draft/mounts.
        store.instances.update(|list| {
            if let Some(i) = list.iter_mut().find(|i| i.key() == "boot-a") {
                i.agent = Some("/agent/root".to_string());
            }
        });
        let ok_res = dispatch_confirmed_step(
            registry,
            ids::COMPOSER_SUBMIT,
            "press",
            vec![json!({
                "prompt": "confirmed work",
                "instance_key": "boot-a",
                "agent": "/agent/root",
                "mounts": []
            })],
        );
        assert_eq!(ok_res["ok"], json!(true), "expected ok submit: {ok_res:?}");
        assert_eq!(
            store.draft.get_untracked(),
            "hijacked draft via channel B",
            "confirmed submit must not read or clear UI draft"
        );
        assert_eq!(
            store.mount_chips.with_untracked(Vec::len),
            1,
            "confirmed submit must not consume unrelated UI mount chips"
        );
    });
}

#[test]
fn confirmed_guarded_controls_reject_missing_explicit_targets() {
    use crate::model::{PendingRequest, RequestKind};

    with_core_bridge(|registry, store| {
        let mut inst = mock_live_instance("boot-g1", "/agent/root", "/agent/root");
        inst.snap.requests.push(PendingRequest {
            id: "req-1".to_string(),
            raw_kind: "input".to_string(),
            kind: RequestKind::Input,
            title: "Provide input".to_string(),
            detail: None,
            reason: None,
            capability: None,
            options: Vec::new(),
            default_option: None,
            has_questions: false,
            question: None,
        });
        store.instances.set(vec![inst]);
        store.focus.set(Some("boot-g1".to_string()));
        store.answer_draft.set("decoy ui answer".to_string());
        store.add_mount_chip(PathBuf::from("/tmp/chip-g1"), false);

        // Open inspector & workstream form so revealed guarded controls are mounted.
        assert_off_page_auto_reveal(registry, ids::INSPECTOR_TAB, "setValue", &[json!("files")]);
        assert_off_page_auto_reveal(
            registry,
            ids::RACK_WORKSTREAM_NAME,
            "setValue",
            &[json!("ws-decoy")],
        );

        let checks = [
            (ids::STAGE_ROLLBACK, "press", vec![json!(1)]),
            (ids::MOUNT_CHIP_TOGGLE, "press", vec![]),
            (ids::MOUNT_CHIP_TOGGLE, "press", vec![json!("/tmp/chip-g1")]),
            (ids::MOUNT_CHIP_REMOVE, "press", vec![]),
            (ids::INSPECTOR_FINDER_MOUNT, "press", vec![]),
            (ids::RACK_WORKSTREAM_CREATE, "press", vec![json!("ws-only")]),
            (
                ids::YIELD_ANSWER,
                "press",
                vec![json!({
                    "instance_key": "boot-g1",
                    "agent": "/agent/root",
                    "request_id": "req-1"
                })],
            ),
        ];

        for (id, action, args) in checks {
            let res = dispatch_confirmed_step(registry, id, action, args);
            assert_eq!(
                res["ok"],
                json!(false),
                "expected {id} to reject missing explicit target/args after confirm: {res:?}"
            );
        }
    });
}

#[test]
fn rollback_frame_rejects_stale_snapshot_during_agent_switch() {
    use crate::model::{TapeFrame, TapeKind};

    with_core_bridge(|registry, store| {
        let mut inst = mock_live_instance("boot-rb-1", "/agent/root", "/agent/root");
        inst.snap.tape_frames = vec![TapeFrame {
            index: 0,
            kind: TapeKind::Checkpoint,
            label: "cp-0".into(),
            summary: "Root checkpoint".into(),
            body: String::new(),
            checkpoint_id: Some("cp-0".into()),
            is_command: false,
            rollback_turns: Some(1),
        }];
        let _ = inst.select_agent("/agent/9".to_string());
        assert_eq!(inst.agent_path(), "/agent/9");
        assert!(!inst.snap_current());

        store.instances.set(vec![inst]);
        store.focus.set(Some("boot-rb-1".to_string()));

        // While snap still belongs to `/agent/root`, rollback by frame for `/agent/9` must reject stale snapshot.
        let stale = dispatch_confirmed_step(
            registry,
            ids::STAGE_ROLLBACK,
            "press",
            vec![json!({
                "instance_key": "boot-rb-1",
                "agent": "/agent/9",
                "tape_revision": "0000000000000000", "frame": 0
            })],
        );
        assert_eq!(
            stale["ok"],
            json!(false),
            "expected stale rejection: {stale:?}"
        );
        assert!(
            stale["results"][0]["error"]
                .as_str()
                .unwrap_or("")
                .contains("stale"),
            "expected stale snapshot error, got: {stale:?}"
        );

        // Once snapshot catches up to `/agent/9`, confirmed frame rollback succeeds.
        store.instances.update(|list| {
            if let Some(i) = list.iter_mut().find(|i| i.key() == "boot-rb-1") {
                i.snap.agent = "/agent/9".to_string();
            }
        });
        let stale_revision = confirm_after(
            registry,
            ids::STAGE_ROLLBACK,
            "press",
            vec![
                json!({"instance_key":"boot-rb-1","agent":"/agent/9","frame":0,"tape_revision":"0000000000000000"}),
            ],
            || store.instances.update(|list| list[0].snap.tape_hash = 1),
        );
        assert_eq!(stale_revision["ok"], false);
        let fresh = dispatch_confirmed_step(
            registry,
            ids::STAGE_ROLLBACK,
            "press",
            vec![json!({
                "instance_key": "boot-rb-1",
                "agent": "/agent/9",
                "tape_revision": "0000000000000001", "frame": 0
            })],
        );
        assert_eq!(
            fresh["ok"],
            json!(true),
            "expected fresh rollback ok: {fresh:?}"
        );
    });
}

#[test]
fn mcp_json_input_redacts_credentials_across_snapshot_query_and_observe() {
    with_core_bridge(|registry, store| {
        assert_off_page_auto_reveal(
            registry,
            ids::SETTINGS_MEMORY_QUERY,
            "setQuery",
            &[json!("")],
        );
        assert!(store.settings_open.get_untracked());

        let events: Arc<Mutex<Vec<ObservedChange>>> = Arc::new(Mutex::new(Vec::new()));
        let events_sink = Arc::clone(&events);
        let _guard = registry.observe(
            move |ev| {
                events_sink
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(ev.clone());
            },
            ObserveOptions::default(),
        );

        let secret_mcp = r#"{
  "mcpServers": {
    "remote": {
      "url": "https://mcp.example.com",
      "headers": { "Authorization": "Bearer sk-live-secret-token" },
      "env": { "API_KEY": "sk-env-secret" }
    }
  }
}"#;
        let parts =
            use_part::<InputParts>(ids::SETTINGS_MCP_JSON).expect("SETTINGS_MCP_JSON mounted");
        parts.set_value(secret_mcp).unwrap();
        assert_eq!(store.mcp_json_draft.get_untracked(), secret_mcp);

        let snap = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(true),
            limit: Some(0),
            ..Default::default()
        });
        let comp = snap
            .iter()
            .find(|c| {
                resolve_control_id(registry, &c.r#ref).as_deref() == Some(ids::SETTINGS_MCP_JSON)
            })
            .expect("SETTINGS_MCP_JSON component present");
        assert_eq!(comp.state.get("value"), Some(&json!(REDACTED)));
        let snap_serialized = serde_json::to_string(&snap).unwrap();
        assert!(!snap_serialized.contains("sk-live-secret-token"));
        assert!(!snap_serialized.contains("sk-env-secret"));

        let queried = registry.query(&nsh_ui_sdk::nsh_ui_agent::AgentQueryOptions {
            text: Some("Quick Add mcp.json".to_string()),
            ..Default::default()
        });
        let q_comp = queried
            .components
            .iter()
            .find(|c| {
                resolve_control_id(registry, &c.r#ref).as_deref() == Some(ids::SETTINGS_MCP_JSON)
            })
            .expect("SETTINGS_MCP_JSON query result present");
        assert_eq!(q_comp.state.get("value"), Some(&json!(REDACTED)));

        parts.clear().unwrap();
        assert_eq!(store.mcp_json_draft.get_untracked(), "");

        let recorded = events.lock().unwrap_or_else(|e| e.into_inner());
        let recorded_json = serde_json::to_string(&*recorded).unwrap();
        assert!(!recorded_json.contains("sk-live-secret-token"));
        assert!(!recorded_json.contains("sk-env-secret"));
        assert!(
            recorded.iter().any(|ev| {
                resolve_control_id(registry, &ev.r#ref).as_deref() == Some(ids::SETTINGS_MCP_JSON)
                    && ev.value == json!(REDACTED)
            }),
            "expected redacted change observation for SETTINGS_MCP_JSON: {:?}",
            *recorded
        );
    });
}

#[test]
fn selected_decision_follows_the_request_across_peer_refresh() {
    with_core_bridge(|_, store| {
        let request =
            crate::model::PendingRequest::from_files("same", "confirmation", "Review", "{}");
        let make = |key, active: &str, peer: &str| {
            let mut i = mock_live_instance(key, active, "/agent/7");
            i.snap.requests.push(request.clone());
            i.snap.peers.push(crate::client::Peer {
                path: peer.into(),
                requests: vec![request.clone()],
                ..Default::default()
            });
            i
        };
        store.instances.set(vec![make("a", "/agent/7", "/agent/9")]);
        let selected = store
            .attention()
            .into_iter()
            .find(|a| a.agent == "/agent/9")
            .unwrap();
        store.jump_to_yield(&selected);
        store.instances.set(vec![
            make("b", "/agent/9", "/agent/7"),
            make("a", "/agent/9", "/agent/7"),
        ]);
        assert_eq!(
            store.current_yield().unwrap().2.identity(),
            selected.identity()
        );
        store.prev_yield();
        assert_eq!(store.current_yield().unwrap().2.agent, "/agent/7");
        store.next_yield();
        assert_eq!(
            store.current_yield().unwrap().2.identity(),
            selected.identity()
        );
    });
}

#[test]
fn desktop_keeps_project_follow_up_across_boot_and_root_reattachment() {
    let (mut h, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        install_agent_bridge(store);
        (crate::workbench_root(store), store)
    });
    h.with_agent(move |_| {
        store.projects.set(vec![ProjectRecordDto {
            project_key: "studio".into(),
            canonical_root_path: PathBuf::from("/tmp/alan-proj-a"),
            grant_ref: None,
            counts: ProjectCountsDto::default(),
            active_non_archived: 1,
            unread_inbox_count: 0,
            streams: vec![],
        }]);
        store.selected_project.set(Some("studio".into()));
    });
    h.with_agent(move |_| {
        store.draft.set("follow up".into());
        store.add_mount_chip("/review".into(), false);
        let mut a = mock_live_instance("a", "/agent/7", "/agent/7");
        a.snap = Default::default();
        a.apply_attaching(1);
        store
            .instances
            .set(vec![a, mock_live_instance("b", "/agent/7", "/agent/7")]);
        store.select_instance("a");
    });
    h.with_agent(move |_| {
        assert_eq!(store.draft.get(), "follow up");
        assert_eq!(store.mount_chips.get().len(), 1);
        store
            .instances
            .update(|list| list[0] = mock_live_instance("a", "/agent/7", "/agent/7"));
    });
    h.with_agent(move |_| {
        assert_eq!(crate::desktop::window_commands(store).len(), 1);
        assert_eq!(store.draft.get(), "follow up");
        store.draft.set("reconnecting".into());
        store.instances.update(|l| {
            l[0].begin_reattach();
        });
    });
    h.with_agent(move |_| {
        assert_eq!(store.draft.get(), "reconnecting");
        store.instances.update(|l| {
            assert!(l[0].apply_live("/agent/7".into(), 2));
        });
    });
    h.with_agent(move |_| {
        assert_eq!(store.draft.get(), "reconnecting");
        store.select_instance("b");
    });
    h.with_agent(move |_| {
        assert!(store.draft.get().is_empty());
        store.select_instance("a");
    });
    h.with_agent(move |_| {
        assert_eq!(store.draft.get(), "reconnecting");
        assert_eq!(store.mount_chips.get()[0].path, PathBuf::from("/review"));
        assert_eq!(crate::desktop::window_commands(store).len(), 2);
    });
}

#[test]
fn recovered_commands_never_absorb_another_draft_or_its_mounts() {
    let (mut h, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        (view(), store)
    });
    h.with_agent(move |_| {
        store.instances.set(vec![
            mock_live_instance("a", "/agent/7", "/agent/7"),
            mock_live_instance("b", "/agent/7", "/agent/7"),
        ]);
        store.select_instance("a");
    });
    h.with_agent(move |_| {
        store.draft.set("typing".into());
        store.add_mount_chip("/current".into(), false);
        store.select_instance("b");
    });
    h.with_agent(move |_| {
        for (text, path) in [("!pwd", "/first"), ("!ls", "/second")] {
            store.recover_prompt(
                "a".into(),
                "/agent/7".into(),
                text.into(),
                vec![crate::model::MountChip::new(path.into(), false)],
            );
        }
        assert_eq!(store.parked_count(), 0);
        assert!(store.draft.get().is_empty());
        store.select_instance("a");
    });
    h.with_agent(move |_| {
        assert_eq!(store.parked_count(), 2);
        assert_eq!(store.draft.get(), "typing");
        for (text, path) in [
            ("!pwd", "/first"),
            ("!ls", "/second"),
            ("typing", "/current"),
        ] {
            store.next_draft();
            assert_eq!(store.draft.get(), text);
            assert_eq!(store.mount_chips.get().len(), 1);
            assert_eq!(store.mount_chips.get()[0].path, PathBuf::from(path));
        }
        store.remove_boot("a");
        assert_eq!(store.parked_count(), 0);
    });
}

#[test]
fn desktop_mount_switches_same_pid_across_boots_and_restores_drafts() {
    let (mut h, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        install_agent_bridge(store);
        (crate::workbench_root(store), store)
    });
    h.with_agent(move |_| {
        store.instances.set(vec![
            mock_live_instance("a", "/agent/7", "/agent/7"),
            mock_live_instance("b", "/agent/7", "/agent/7"),
        ]);
        store.select_instance("a");
    });
    h.with_agent(move |_| {
        store.draft.set("only a".into());
        store.add_mount_chip("/project-a".into(), false);
        store.select_instance("b");
    });
    h.with_agent(move |_| {
        assert!(store.draft.get().is_empty());
        assert!(store.mount_chips.get().is_empty());
        assert_eq!(crate::desktop::window_commands(store).len(), 2);
        store.step(-1);
    });
    h.with_agent(move |_| {
        assert_eq!(store.draft.get(), "only a");
        assert_eq!(store.mount_chips.get()[0].path, PathBuf::from("/project-a"));
        store.browse_active(crate::desktop::HISTORY);
    });
    h.with_agent(move |_| {
        assert_eq!(crate::desktop::window_commands(store).len(), 3);
        assert!(store.stage_obscured());
        store.stage_tab.set(StageTab::Changes);
        crate::handle_escape(store);
        assert_eq!(store.stage_tab.get(), StageTab::Changes);
        store.select_instance("a");
        assert!(!store.stage_obscured());
        assert_eq!(crate::desktop::window_commands(store).len(), 3);
        assert_eq!(store.draft.get(), "only a");
        store.apply_page(
            "a".into(),
            1,
            crate::desktop::PageContent::Error("test".into()),
        );
        store.quick("agent");
    });
    h.with_agent(move |_| assert!(store.palette_open.get()));
}

fn idle_boot(boot: &str) -> crate::state::Instance {
    let mut i = mock_live_instance(boot, "/agent/7", "/agent/7");
    let s = &mut i.snap;
    s.activity = crate::model::Activity::Idle;
    s.requests_complete = true;
    s.queue.known = true;
    s.queue.revision = 1;
    s.observed = Some(std::time::Instant::now());
    s.peers_observed = s.observed;
    s.census_complete = true;
    for pid in [7, 9] {
        s.processes.push(crate::model::ProcessNode {
            pid,
            agent_path: format!("/agent/{pid}"),
            parent_pid: None,
            status: "live".into(),
            isolation: String::new(),
            title: String::new(),
        });
    }
    s.peers.push(crate::client::Peer {
        path: "/agent/9".into(),
        activity: s.activity,
        queue: s.queue.clone(),
        requests_complete: true,
        ..Default::default()
    });
    i
}

#[test]
fn quit_includes_work_behind_idle_root_but_excludes_terminal_hosts() {
    with_core_bridge(|_, store| {
        let mut managed = idle_boot("managed");
        let mut terminal = idle_boot("external");
        terminal.managed = false;
        terminal.snap.activity = crate::model::Activity::Running;
        managed.snap.peers[0]
            .queue
            .pending_submission_ids
            .push("pending".into());
        store.instances.set(vec![terminal, managed]);
        store.request_quit();
        assert!(store.confirm_quit.get_untracked());
        let summary = store.stop_summary();
        assert!(summary.contains("1 waiting"));
        assert!(!summary.contains("external"));
        crate::handle_escape(store);
        assert!(!store.confirm_quit.get_untracked());
        assert_eq!(store.instances.get_untracked().len(), 2);
    });
}

#[test]
fn stop_confirmation_does_not_follow_focus_or_a_replacement_boot() {
    with_core_bridge(|_, store| {
        let mut old = idle_boot("original");
        old.snap.peers[0].activity = crate::model::Activity::Running;
        store.instances.set(vec![old, idle_boot("other")]);
        store.request_stop("original");
        store.focus.set(Some("other".into()));
        assert!(store.stop_summary().contains("1 running"));
        assert!(!store.stop_summary().contains("other"));
        store.instances.set(vec![idle_boot("other")]);
        store.confirm_shutdown();
        assert_eq!(store.instances.get_untracked()[0].key(), "other");
    });
}

#[test]
fn missing_stale_and_uncertain_observations_never_prove_idle() {
    let mut i = idle_boot("boot");
    assert!(!i.work().partial);
    i.snap.peers_observed = Some(std::time::Instant::now() - std::time::Duration::from_secs(60));
    assert!(i.work().partial);
    i.snap.peers_observed = i.snap.observed;
    i.snap.peers[0]
        .queue
        .uncertain_submission_ids
        .push("unknown".into());
    assert!(i.work().partial);
    i.snap.peers.clear();
    assert!(i.work().partial);
}

#[test]
fn quit_during_startup_warns_and_stopping_rejects_new_work() {
    with_core_bridge(|_, store| {
        let dir = PathBuf::from("/fixture/starting");
        store.waking_projects.update(|paths| {
            paths.insert(dir.clone());
        });
        store.request_quit();
        assert!(store.confirm_quit.get_untracked());
        assert!(store.stop_summary().contains("1 starting"));
        store.cancel_shutdown();
        assert!(store.is_starting_project(&dir));
        assert!(!store.quitting.get_untracked());

        store.quitting.set(true);
        store.draft.set("unfinished".into());
        store.submit(false);
        assert_eq!(store.draft.get_untracked(), "unfinished");
        assert!(
            store
                .submit_confirmed(
                    crate::state::ConfirmedSubmitTarget::Instance {
                        instance_key: "boot".into(),
                        agent: "/agent/8".into()
                    },
                    "do not dispatch".into(),
                    false,
                    Vec::new()
                )
                .unwrap_err()
                .contains("stopping")
        );
        store.launch_independent_in(PathBuf::from("/fixture/another"), None);
        assert!(store.shutdown_pending());
        store.waking_projects.update(|paths| {
            paths.remove(&dir);
        });
        assert!(!store.shutdown_pending());
    });
}

#[test]
fn file_notice_hints_are_typed_visible_and_edge_triggered() {
    let (mut harness, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install_agent_bridge(store);
        (view(), store)
    });
    let rollback = crate::model::parse_notice(
        br#"{"version":1,"kind":"rollback","message":"alan.composer.submit"}"#,
    )
    .unwrap();
    assert!(
        crate::model::parse_notice(br#"{"version":99,"kind":"rollback","message":"ignore"}"#)
            .is_none()
    );
    let mut a = mock_live_instance("a", "/agent/8", "/agent/8");
    a.snap.observed = Some(std::time::Instant::now());
    let mut b = mock_live_instance("b", "/agent/8", "/agent/8");
    b.snap.observed = a.snap.observed;
    b.snap.notice = Some(rollback.clone());
    b.snap.rollback_event = Some(100);
    harness.with_agent(move |_| {
        store.instances.set(vec![a, b]);
        store.open_agent("a".into(), "/agent/8".into(), false);
        store.draft.set("original".into());
    });
    harness.with_agent(move |_| {
        assert!(store.viewport_notice.get().is_none());
        store.instances.update(|l| {
            l[0].snap.notice = Some(rollback);
            l[0].snap.rollback_event = Some(42);
        });
    });
    harness.with_agent(move |_| {
        assert!(
            store
                .viewport_notice
                .get()
                .unwrap()
                .starts_with("Tape rollback")
        );
        assert_eq!(store.draft.get(), "original");
        assert!(store.toast.get().is_none());
        store.viewport_notice.set(None);
        store
            .instances
            .update(|l| l[0].snap.observed = Some(std::time::Instant::now()));
    });
    harness.with_agent(move |_| {
        assert!(store.viewport_notice.get().is_none());
        store.open_agent("b".into(), "/agent/8".into(), false);
    });
    harness.with_agent(move |_| assert!(store.viewport_notice.get().is_none()));
}
