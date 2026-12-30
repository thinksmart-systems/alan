use super::*;
use crate::cli_bridge::{ProjectCountsDto, ProjectRecordDto};
use crate::host_runner::Posture;
use crate::state::{SettingsTab, StageTab, ThemeMode};
use nsh_core::prelude::{signal, view};
use nsh_ui_sdk::nsh_ui_agent::{
    AgentSnapshotOptions, AgentStep, ObserveOptions, ObservedChange, REDACTED,
};
use nsh_ui_sdk::{
    AgentCoreHarness, AgentTestHarness, DialogParts, InputParts, InputPartsConfig, SelectParts,
    TabsParts, assert_off_page_auto_reveal, assert_parts_parity, use_input_parts, use_part,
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
fn viewport_prefill_and_clear_detach_only_removed_markers() {
    with_core_bridge(|registry, store| {
        let agent = "/agent/root";
        store
            .instances
            .set(vec![mock_live_instance("boot", agent, agent)]);
        store.focus.set(Some("boot".into()));
        let scope = crate::canvas::live_scope_key(store);
        let to = crate::desktop::point::Recipient::current(store).unwrap();
        store.composer_chips.update(|c| {
            for name in ["one", "two"] {
                c.add_observation(
                    &scope,
                    format!("{name}\n{{}}"),
                    name.into(),
                    name.into(),
                    to.clone(),
                )
                .unwrap();
            }
        });
        store.draft.set("〔ref 1〕 〔ref 2〕".into());
        let edit = |action: &str, args: Value| {
            let request = IpcRequest::new(
                "draft",
                "act",
                json!({"steps": [{
                    "ref": ids::VIEWPORT_COMPOSER_DRAFT, "action": action, "args": args
                }]}),
            );
            let reply = crate::control_ipc::dispatch_viewport_ipc_request(registry, &request);
            assert_eq!(reply.result.unwrap()["ok"], json!(true));
        };
        let next = "line 1\nline 2\nline 3\n〔ref 2〕";
        edit("setValue", json!([next]));
        assert_eq!(store.draft.get(), next);
        let kept = store.composer_chips.with(|c| c.references(&scope));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].display_label, "two");
        edit("clear", json!([]));
        assert!(store.draft.get().is_empty());
        assert!(!store.composer_chips.with(|c| c.has_any(&scope)));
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
        assert_eq!(focus()["monitor"]["live"], 0);
        store
            .instances
            .set(vec![mock_live_instance("boot", "/agent/8", "/agent/8")]);
        store.open_agent("boot".into(), "/agent/8".into(), false);
        let first = focus()["view"].clone();
        assert_eq!(first["kind"], "agent");
        assert_eq!(focus()["monitor"]["live"], 1);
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
                owner_kind: "cli".to_string(),
                readiness: "ready".to_string(),
                socket: PathBuf::from("/tmp/alan-runtime-123/Alan OS/namespace.ap.sock"),
            },
        };
        store.instances.set(vec![crate::state::Instance {
            candidate: cand,
            agent: Some("/agent/root".to_string()),
            focus_epoch: 1,
            snapshot_epoch: 1,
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

// Exercise the SDK handlers' own stale-target guards independently of socket policy.
fn dispatch_in_process(registry: &AgentRegistry, req: &IpcRequest) -> IpcResponse {
    nsh_ui_sdk::dispatch_ipc_request(registry, req, Some(&fail_closed_confirm_policy()))
}

#[test]
fn channel_a_cannot_spend_even_a_valid_sdk_confirmation_for_owner_actions() {
    with_core_bridge(|registry, store| {
        let before = store.default_posture.get_untracked();
        let mut step = json!({"ref":ids::SETTINGS_POSTURE,"action":"setValue","args":["trusted"]});
        let challenge = dispatch_in_process(
            registry,
            &IpcRequest::new("a", "act", json!({"steps":[step]})),
        )
        .result
        .unwrap();
        step["confirmToken"] = json!(challenge["results"][0]["confirmToken"].as_str().unwrap());
        for op in [
            step,
            json!({"ref":ids::COMPOSER_SUBMIT,"action":"press"}),
            json!({"ref":ids::YIELD_APPROVE,"action":"press"}),
            json!({"ref":ids::COMPOSER_CONTINUE_QUEUE,"action":"press"}),
        ] {
            let result = dispatch_external_ipc_request(
                registry,
                &IpcRequest::new("b", "act", json!({"steps":[op]})),
            )
            .result
            .unwrap();
            assert_eq!(result["ok"], false, "{result}");
            assert!(result["results"][0].get("confirmToken").is_none());
        }
        assert_eq!(store.default_posture.get_untracked(), before);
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
                    .unwrap()
                    .select("tape")
                    .unwrap();
            },
            json!("tape"),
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
                    .select("external_clients")
                    .unwrap();
            },
            json!("external_clients"),
            AgentStep::new(ids::SETTINGS_TAB, "setValue").with_arg(json!("remote")),
            json!("remote"),
        );
        assert_eq!(store.settings_tab.get_untracked(), SettingsTab::Remote);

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
        // 1. Memory tile -> MEMORY_QUERY auto-reveal
        assert!(!store.memory_open.get_untracked());
        assert_off_page_auto_reveal(registry, ids::MEMORY_QUERY, "setValue", &[json!("tailnet")]);
        assert!(store.memory_open.get_untracked());
        assert_eq!(store.memory.with_untracked(|m| m.query.clone()), "tailnet");
        store.close_memory();

        // 1b. Quartermaster tile -> QUARTERMASTER_FILTER auto-reveal
        assert!(!store.quartermaster_open.get_untracked());
        assert_off_page_auto_reveal(
            registry,
            ids::QUARTERMASTER_FILTER,
            "setValue",
            &[json!("mcp_bridge")],
        );
        assert!(store.quartermaster_open.get_untracked());
        assert_eq!(
            store.quartermaster.with_untracked(|qm| qm.filter),
            crate::quartermaster::FacetFilter::McpBridge
        );
        store.close_quartermaster();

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

        assert!(<StageTab as nsh_ui_sdk::AgentChoice>::from_wire("files").is_none());
        assert_eq!(
            <StageTab as nsh_ui_sdk::AgentChoice>::from_wire("context"),
            Some(StageTab::Context)
        );
        assert_eq!(
            <StageTab as nsh_ui_sdk::AgentChoice>::from_wire("usage"),
            Some(StageTab::Usage)
        );
        assert!(!store.workstream_form_open.get_untracked());
        assert_off_page_auto_reveal(
            registry,
            ids::RACK_WORKSTREAM_NAME,
            "setValue",
            &[json!("api-v2")],
        );
        assert!(store.workstream_form_open.get_untracked());
        assert_eq!(store.workstream_name.get_untracked(), "api-v2");
        store.workstream_form_open.set(false);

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
        store.stage_tab.set(StageTab::Tape);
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
        assert_eq!(store.stage_tab.get_untracked(), StageTab::Tape);
        crate::handle_escape(store);
        assert_eq!(store.stage_tab.get_untracked(), StageTab::Conversation);
    });
}

#[test]
fn yield_confirm_token_rejects_stale_or_missing_request_identity() {
    use crate::model::{PendingRequest, RequestKind};

    with_core_bridge(|registry, store| {
        let mk_req = |id: &str, title: &str| PendingRequest {
            review: None,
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
            browser: None,
            quartermaster: None,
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
                owner_kind: "cli".to_string(),
                readiness: "ready".to_string(),
                socket: PathBuf::from("/tmp/alan-yield-test/Alan OS/namespace.ap.sock"),
            },
        };
        store.instances.set(vec![crate::state::Instance {
            candidate: cand,
            agent: Some("/agent/root".to_string()),
            focus_epoch: 1,
            snapshot_epoch: 1,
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
        let challenge = dispatch_in_process(
            registry,
            &IpcRequest::new(
                "yc-1",
                "act",
                json!({ "steps": [{ "ref": ids::YIELD_APPROVE, "action": "press", "args": [r1_target] }] }),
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

        let stale_replay = dispatch_in_process(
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
            let chal = dispatch_in_process(
                registry,
                &IpcRequest::new(
                    "ym-1",
                    "act",
                    json!({ "steps": [{ "ref": id, "action": action, "args": args }] }),
                ),
            );
            let tok = chal.result.unwrap()["results"][0]["confirmToken"]
                .as_str()
                .expect("confirmToken")
                .to_string();
            let exec = dispatch_in_process(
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
                owner_kind: "cli".to_string(),
                readiness: "ready".to_string(),
                socket: PathBuf::from("/tmp/alan-palette-test/Alan OS/namespace.ap.sock"),
            },
        };
        store.instances.set(vec![crate::state::Instance {
            candidate: cand,
            agent: Some("/agent/root".to_string()),
            focus_epoch: 1,
            snapshot_epoch: 1,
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
        for command in ["ToggleMountFinder", "Independent", "NewWorkstream", "Stop"] {
            assert!(!items.iter().any(|item| item.value == command));
            let blocked = dispatch_external_ipc_request(
                registry,
                &IpcRequest::new(
                    "blocked",
                    "act",
                    json!({"steps": [{
                        "ref": ids::PALETTE_QUERY, "action": "setValue", "args": [command]
                    }]}),
                ),
            )
            .result
            .unwrap();
            assert_eq!(blocked["ok"], false, "{command}");
            if command == "Independent"
                || (command == "ToggleMountFinder"
                    && crate::platform_chrome::PlatformChrome::current().supports_namespace_reify)
            {
                assert!(
                    blocked["results"][0]["error"]
                        .as_str()
                        .unwrap()
                        .contains("requires"),
                    "{blocked}"
                );
            } else if command == "ToggleMountFinder" {
                assert!(
                    blocked["results"][0]["error"]
                        .as_str()
                        .unwrap()
                        .contains("unknown command"),
                    "{blocked}"
                );
            }
            assert!(store.palette_open.get_untracked());
        }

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
    let challenge = dispatch_in_process(
        registry,
        &IpcRequest::new(
            "conf-chal",
            "act",
            json!({ "steps": [{ "ref": id, "action": action, "args": args }] }),
        ),
    );
    let tok = challenge.result.unwrap()["results"][0]["confirmToken"]
        .as_str()
        .expect("confirmToken minted")
        .to_string();
    before_confirmation();
    dispatch_in_process(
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
            owner_kind: "cli".to_string(),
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
        snapshot_epoch: 1,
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

#[path = "agent_bridge_tests_extra.rs"]
mod extra;

#[test]
fn focus_link_does_not_report_a_new_attachment_for_another_live_process() {
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    h.with_agent(move |_| {
        let mut host = mock_live_instance("boot", "/agent/8", "/agent/8");
        host.snap.child_issue = Some(crate::client::ChildIssue::Exited);
        host.select_agent("/agent/9".into());
        assert!(!host.snap_current());
        assert_eq!(super::focus_link(store, Some(&host)), "live");
    });
}
