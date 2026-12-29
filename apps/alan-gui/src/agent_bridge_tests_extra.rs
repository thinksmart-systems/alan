use super::*;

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
        let challenge = dispatch_in_process(
            registry,
            &IpcRequest::new(
                "cmp-chal",
                "act",
                json!({
                    "steps": [{
                        "ref": ids::COMPOSER_SUBMIT,
                        "action": "press",
                        "args": [confirmed_payload]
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
        let stale_exec = dispatch_in_process(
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
            review: None,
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
            browser: None,
            quartermaster: None,
        });
        store.instances.set(vec![inst]);
        store.focus.set(Some("boot-g1".to_string()));
        store.answer_draft.set("decoy ui answer".to_string());
        store.add_mount_chip(PathBuf::from("/tmp/chip-g1"), false);

        store.open_stage_tab(StageTab::Context);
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
            input_number: None,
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
                let mut next = i.snap.clone();
                next.agent = "/agent/9".to_string();
                i.apply_snapshot(next, i.focus_epoch);
                assert!(i.snap_current());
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
fn quartermaster_secret_and_mcp_json_inputs_redact_credentials_across_snapshot_query_and_observe() {
    with_core_bridge(|registry, store| {
        assert_off_page_auto_reveal(
            registry,
            ids::QUARTERMASTER_FILTER,
            "setValue",
            &[json!("all")],
        );
        assert!(store.quartermaster_open.get_untracked());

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
        let parts = use_part::<InputParts>(ids::QUARTERMASTER_MCP_JSON_INPUT)
            .expect("QUARTERMASTER_MCP_JSON_INPUT mounted");
        parts.set_value(secret_mcp).unwrap();
        assert_eq!(
            store
                .quartermaster
                .with_untracked(|qm| qm.mcp_json_draft.clone()),
            secret_mcp
        );

        let secret_parts = use_part::<InputParts>(ids::QUARTERMASTER_SECRET_INPUT)
            .expect("QUARTERMASTER_SECRET_INPUT mounted");
        secret_parts.set_value("ghp_ultra_secret_pat_123").unwrap();
        assert_eq!(
            store
                .quartermaster
                .with_untracked(|qm| qm.secret_draft.clone()),
            "ghp_ultra_secret_pat_123"
        );

        let snap = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(true),
            limit: Some(0),
            ..Default::default()
        });
        for retired in [
            "alan.settings.mcp",
            "alan.settings.skills",
            "alan.settings.memory",
            "alan.settings.mcp_json",
            "alan.settings.mcp_allow_net",
            "alan.settings.memory_query",
        ] {
            assert!(
                !snap
                    .iter()
                    .any(|c| resolve_control_id(registry, &c.r#ref).as_deref() == Some(retired)),
                "retired settings control `{retired}` must not appear in snapshot"
            );
        }
        for control_id in [
            ids::QUARTERMASTER_MCP_JSON_INPUT,
            ids::QUARTERMASTER_SECRET_INPUT,
        ] {
            let comp = snap
                .iter()
                .find(|c| resolve_control_id(registry, &c.r#ref).as_deref() == Some(control_id))
                .unwrap_or_else(|| panic!("{control_id} component present"));
            assert_eq!(comp.state.get("value"), Some(&json!(REDACTED)));
        }
        let snap_serialized = serde_json::to_string(&snap).unwrap();
        assert!(!snap_serialized.contains("sk-live-secret-token"));
        assert!(!snap_serialized.contains("sk-env-secret"));
        assert!(!snap_serialized.contains("ghp_ultra_secret_pat_123"));

        let queried = registry.query(&nsh_ui_sdk::nsh_ui_agent::AgentQueryOptions {
            text: Some("Quartermaster mcp.json Input".to_string()),
            ..Default::default()
        });
        let q_comp = queried
            .components
            .iter()
            .find(|c| {
                resolve_control_id(registry, &c.r#ref).as_deref()
                    == Some(ids::QUARTERMASTER_MCP_JSON_INPUT)
            })
            .expect("QUARTERMASTER_MCP_JSON_INPUT query result present");
        assert_eq!(q_comp.state.get("value"), Some(&json!(REDACTED)));

        parts.clear().unwrap();
        secret_parts.clear().unwrap();
        assert!(
            store
                .quartermaster
                .with_untracked(|qm| qm.mcp_json_draft.is_empty())
        );
        assert!(
            store
                .quartermaster
                .with_untracked(|qm| qm.secret_draft.is_empty())
        );

        let recorded = events.lock().unwrap_or_else(|e| e.into_inner());
        let recorded_json = serde_json::to_string(&*recorded).unwrap();
        assert!(!recorded_json.contains("sk-live-secret-token"));
        assert!(!recorded_json.contains("sk-env-secret"));
        assert!(!recorded_json.contains("ghp_ultra_secret_pat_123"));
        assert!(
            recorded.iter().any(|ev| {
                resolve_control_id(registry, &ev.r#ref).as_deref()
                    == Some(ids::QUARTERMASTER_MCP_JSON_INPUT)
                    && ev.value == json!(REDACTED)
            }),
            "expected redacted change observation for QUARTERMASTER_MCP_JSON_INPUT: {:?}",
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
fn jump_to_yield_keeps_the_second_draft_only_for_the_same_review() {
    use crate::model::{PendingRequest, ProcessNode};

    for replaced in [false, true] {
        let (mut h, store) = AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (view(), store)
        });
        h.with_agent(move |_| {
            let mut i = mock_live_instance("a", "/agent/7", "/agent/7");
            i.snap.root_known = true;
            i.snap.observed = Some(std::time::Instant::now());
            i.snap.peers_observed = i.snap.observed;
            i.snap.processes.push(ProcessNode {
                pid: 9,
                parent_pid: Some(7),
                agent_path: "/agent/9".into(),
                status: "running".into(),
                title: "Inspect".into(),
            });
            i.snap.peers.push(crate::client::Peer {
                path: "/agent/9".into(),
                requests: ["first", "second"]
                    .map(|id| {
                        let mut r = PendingRequest::from_files(id, "question", "Choose", "{}");
                        r.review = Some(format!("review-{id}"));
                        r
                    })
                    .to_vec(),
                requests_complete: true,
                ..Default::default()
            });
            let mut other = mock_live_instance("b", "/agent/9", "/agent/9");
            other
                .snap
                .requests
                .push(i.snap.peers[0].requests[1].clone());
            store.instances.set(vec![i, other]);
            store.select_instance("a");
        });
        h.flush_tasks();
        h.with_agent(move |_| {
            let selected = store.inline_attention().remove(1);
            store.select_yield(&selected);
            store.answer_draft.set("second answer".into());
            store.jump_to_yield(&selected);
        });
        h.flush_tasks();
        h.with_agent(move |_| {
            assert!(!store.focused().unwrap().snap_current());
            assert!(store.inline_attention().is_empty());
            let selected = store.yield_selection.get().unwrap();
            assert_eq!(store.attention()[0].key, "b");
            assert!(store.current_yield().is_none());
            assert_eq!(store.answer_draft.get(), "second answer");
            assert!(!store.respond(&selected, "too early"));
            store.instances.update(|instances| {
                let i = &mut instances[0];
                let mut snap = mock_live_instance("a", "/agent/9", "/agent/7").snap;
                snap.requests = i.snap.peers[0].requests.clone();
                if replaced {
                    snap.requests[1].review = Some("replacement".into());
                }
                i.apply_snapshot(snap, i.focus_epoch);
            });
        });
        h.flush_tasks();
        h.with_agent(move |_| {
            if replaced {
                assert!(store.yield_selection.get().is_none());
                assert!(store.answer_draft.get().is_empty());
            } else {
                let (index, count, shown) = store.current_inline_attention().unwrap();
                assert_eq!((index, count), (1, 2));
                assert_eq!(shown.request.id, "second");
                assert_eq!(store.answer_draft.get(), "second answer");
            }
        });
    }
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
        store.stage_tab.set(StageTab::Tape);
        crate::handle_escape(store);
        assert_eq!(store.stage_tab.get(), StageTab::Tape);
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

#[test]
fn agent_presence_tracks_ipc_act_events_and_redacts_secret_inputs() {
    use nsh_ui_sdk::nsh_ui_agent::{AgentActor, AgentPresencePhase, with_agent_actor};
    use nsh_ui_sdk::{format_cursor_caption, use_agent_presence};

    let (mut harness, (store, presence, secret_value)) = AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        install_agent_bridge(store);
        let presence = use_agent_presence();
        let secret_value = signal(String::new());
        let _ = use_input_parts(
            InputPartsConfig::new(
                "alan.test.secret_token",
                "API Token",
                move || secret_value.get(),
                move |v| {
                    secret_value.set(v.to_string());
                    Ok(())
                },
            )
            .secret(true),
        );
        (view(), (store, presence, secret_value))
    });

    harness.with_agent(move |registry| {
        assert!(presence.active_cursors().is_empty());

        // 1. IPC `act` through Channel A updates presence with action + non-secret detail.
        let req = IpcRequest::new(
            "presence-1",
            "act",
            json!({
                "steps": [{
                    "ref": ids::STAGE_TAB,
                    "action": "setValue",
                    "args": ["tape"],
                }]
            }),
        );
        let resp = dispatch_external_ipc_request(registry, &req);
        assert!(resp.ok, "IPC act should succeed: {resp:?}");
        assert_eq!(store.stage_tab.get_untracked(), StageTab::Tape);

        let cursors = presence.active_cursors();
        assert_eq!(cursors.len(), 1);
        assert_eq!(cursors[0].actor.id, "agent");
        assert_eq!(cursors[0].action, "setValue");
        assert_eq!(cursors[0].detail.as_deref(), Some("tape"));
        assert_eq!(cursors[0].phase, AgentPresencePhase::Settled);

        // 2. Named worker actor acting on a `secret` input must redact its value from presence.
        let secret_step = AgentStep {
            r#ref: "alan.test.secret_token".to_string(),
            action: "setValue".to_string(),
            args: vec![json!("sk-live-super-secret-value")],
            row: None,
            confirm_token: None,
            approval_id: None,
        };
        let worker = AgentActor::new("worker/docs-audit", "Docs Audit");
        let outcomes = with_agent_actor(worker, || registry.act(&[secret_step], None));
        assert_eq!(outcomes.len(), 1);
        assert!(
            outcomes[0].ok,
            "secret input act should succeed: {outcomes:?}"
        );
        assert_eq!(secret_value.get_untracked(), "sk-live-super-secret-value");

        let worker_cursor = presence.cursor_for("worker/docs-audit");
        assert!(worker_cursor.is_some(), "worker actor should be tracked");
        if let Some(cursor) = worker_cursor {
            assert_eq!(cursor.action, "setValue");
            assert_eq!(cursor.detail, None, "secret input value must be redacted");
            let caption = format_cursor_caption(&cursor);
            assert!(
                !caption.contains("sk-live-super-secret-value"),
                "caption must never echo secret text: {caption}"
            );
            assert!(caption.contains("Docs Audit"));
        }
    });
}
