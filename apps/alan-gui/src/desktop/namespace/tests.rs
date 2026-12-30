use super::*;
use crate::desktop::tests::press_text;

#[test]
#[ignore = "requires the disposable product gate Host"]
fn product_scoped_history() -> anyhow::Result<()> {
    use crate::client::{attach, close_session_sync, open_session_sync};
    let home = std::path::PathBuf::from(std::env::var("ALAN_LAUNCH_FIXTURE")?);
    assert_eq!(std::env::var_os("HOME").as_deref(), Some(home.as_os_str()));
    let runtime = home.join("Library/Application Support/Alan/run");
    let candidate =
        crate::discovery::inspect_live(&runtime).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let boot = std::env::var("ALAN_FIXTURE_BOOT")?;
    assert_eq!(candidate.status.boot_id, boot);
    let dir = home.join("same-project");
    std::fs::create_dir_all(&dir)?;
    let rt = tokio::runtime::Runtime::new()?;
    let _guard = rt.enter();
    let session = rt.block_on(attach(&candidate))?;
    let root = rt.block_on(session.root_agent())?;
    let extra = home.join("second-directory");
    std::fs::create_dir_all(&extra)?;
    let saved = crate::cli_bridge::save_host_grant_sync("extra", &extra, false)?;
    let mounts = [crate::model::MountChip::new(extra, false)
        .with_grant(saved.id.clone(), saved.namespace_path)];
    let open = || {
        open_session_sync(
            &candidate,
            &dir,
            LaunchMode::Fresh,
            Posture::Governed,
            &mounts,
        )
    };
    let receipt = |agent: &str| -> anyhow::Result<crate::session_snapshot::SessionReceipt> {
        let bytes = rt.block_on(session.shell.cat(&format!("{agent}/machine/ui/recovery")))?;
        Ok(serde_json::from_slice(&bytes)?)
    };
    let investigation = std::time::Instant::now();
    let prompt = crate::desktop::point::tests::reference_probe();
    // The audit grant exists on the Host, but isn't projected into this Agent.
    crate::cli_bridge::save_host_grant_sync("audit", &home.join("audit"), false)?;
    let ask = |agent: &str, body: &str, marker: &str| -> anyhow::Result<String> {
        rt.block_on(session.submit_draft(agent, body, false, &[], None))?;
        let until = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let snap = rt.block_on(session.snapshot(agent))?;
            if snap.activity == crate::model::Activity::Idle
                && let Some(m) = snap
                    .messages
                    .iter()
                    .find(|m| m.role == crate::model::Role::Assistant && m.text.contains(marker))
            {
                return Ok(m.text.clone());
            }
            assert!(std::time::Instant::now() < until, "missing {marker}");
            std::thread::sleep(Duration::from_millis(80));
        }
    };
    let mut ids = Vec::new();
    let mut challenge = String::new();
    for body in [prompt.as_str(), "launch-probe"] {
        let old = open()?;
        let reply = ask(&old.agent_path, body, "reply-received")?;
        if ids.is_empty() {
            assert!(reply.contains("authorship unknown"));
            let proposal = reply.split_once("Proposal ").unwrap().1;
            let failures = unrelated_changes(proposal);
            assert_eq!(failures.len(), 54);
            challenge = crate::desktop::point::tests::quote_probe(
                proposal.into(),
                &format!(
                    "{} unrelated cases changed, including {}. Keep the 2 pt trial for code pairs only.",
                    failures.len(),
                    failures[0]
                ),
            );
            let revision = ask(&old.agent_path, &challenge, "reply-revised")?;
            assert!(unrelated_changes(revision.split_once("Proposal ").unwrap().1).is_empty());

            std::fs::write(
                home.join("proposal-verified"),
                investigation.elapsed().as_millis().to_string(),
            )?;

            // Scoped Agents have read-only memory. Exercise the writable root as well.
            ask(&root, "launch-probe ordinary-root", "reply-ordinary")?;
            let quoted = crate::desktop::point::tests::quote_probe(
                "selection-sentinel".into(),
                "launch-probe explain this.",
            );
            ask(&root, &quoted, "reply-quoted")?;
        }
        ids.push(receipt(&old.agent_path)?.current_rollout_id);
        close_session_sync(&candidate, old.pid)?;
    }
    std::fs::write(home.join("resume-started"), "ready")?;
    let started = std::time::Instant::now();
    let current = open()?;
    let page = rt.block_on(read_page(&session, HISTORY, &current.agent_path));
    let PageContent::History(catalog) = &page else {
        panic!("no history: {page:?}")
    };
    assert!(ids.iter().all(|id| catalog.resumable(id)), "{catalog:?}");
    assert!(ids.iter().all(
        |id| catalog.entries.iter().any(|entry| entry.rollout_id == *id
            && entry.last_status != "empty"
            && entry.goal_snippet.contains("launch-probe"))
    ));
    let mut inst =
        crate::agent_bridge::tests::mock_live_instance(&boot, &current.agent_path, &root);
    inst.candidate = candidate.clone();
    inst.agent = Some(current.agent_path.clone());
    inst.snap = rt.block_on(session.snapshot(&current.agent_path))?;
    inst.snap.observed = Some(std::time::Instant::now());
    // Compare the fresh scoped Agent and Root from the same live Host census.
    let mut monitor = inst.clone();
    monitor.project_name = None;
    monitor.snap.peers = rt.block_on(session.process_details())?.0;
    monitor.snap.peers_observed = Some(std::time::Instant::now());
    let mut paths = [root.as_str(), current.agent_path.as_str()];
    paths.sort();
    crate::desktop::product_gate::inspect_order(vec![monitor], "Agent path in text order", paths);
    crate::attach_on_launch(runtime);
    let history_data = catalog.clone();
    let history_boot = boot.clone();
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        let visible = signal(false);
        on_host_event("show-history", move |_| visible.set(true));
        let panel = when(
            move || visible.get(),
            move || history(store, history_boot.clone(), history_data.clone()),
        );
        (view().flex_1().child(panel), store)
    });
    let key = boot;
    let source = ids[0].clone();
    let original = current.agent_path;
    h.with_agent(move |_| {
        store.instances.set(vec![inst]);
        store.focus.set(Some(key.clone()));
        store.quit_snapshot_slots.with(|t| {
            t.mounts
                .insert((key.clone(), original.clone()), vec![saved.id]);
        });
        store.scoped_workstreams.with(|v| {
            v.push(crate::state::ScopedWorkstream {
                project_grant_ref: current.project_grant_ref,
                boot: key.clone(),
                agent: original,
                dir,
                posture: "governed".into(),
                project_key: current.project_key,
            })
        });
        store.desktop.pages.update(|pages| {
            pages.insert(
                key.clone(),
                Page {
                    path: HISTORY.into(),
                    content: page,
                    ..Default::default()
                },
            );
        });
        assert!(store.history_selection(&key, &source).is_some());
    });
    h.core_mut()
        .host_event("show-history", &serde_json::Value::Null);
    press_text(&mut h, &ids[0], 0, 1);
    press_text(&mut h, "Continue in new Agent →", 0, 2);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        h.flush_tasks();
        let paths = h.with_agent(move |_| {
            store
                .scoped_workstreams
                .with(|list| list.iter().map(|row| row.agent.clone()).collect::<Vec<_>>())
        });
        if paths.len() > 1 {
            assert_eq!(paths.len(), 2);
            let observed = receipt(&paths[1])?;
            assert_eq!(observed.source_rollout_id.as_ref(), Some(&ids[0]));
            assert!(!ids.contains(&observed.current_rollout_id));
            assert_eq!(rt.block_on(session.root_agent())?, root);
            let snapshot = rt.block_on(session.snapshot(&paths[1]))?;
            let observation = snapshot.continuity.as_ref().expect("current work evidence");
            assert!(snapshot.requests_complete && snapshot.requests.is_empty());
            let lines = observation.summary(true, Some(&[]));
            assert!(lines[1].contains("recovered"), "{lines:?}");
            assert!(lines[4].contains("No pending"), "{lines:?}");
            for marker in [
                prompt.as_str(),
                challenge.as_str(),
                "reply-received",
                "reply-revised",
            ] {
                let matches = snapshot.messages.iter().filter(|m| m.text.contains(marker));
                assert_eq!(matches.count(), 1);
            }
            std::fs::write(
                home.join("resume-confirmed"),
                started.elapsed().as_millis().to_string(),
            )?;
            return Ok(());
        }
        assert!(
            std::time::Instant::now() < deadline,
            "resume failed: {:?}",
            h.with_agent(move |_| store.toast.get_untracked())
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

// Check the proposed fallback against the existing owner, without installing it.
fn unrelated_changes(proposal: &str) -> Vec<String> {
    let fallback = proposal
        .strip_prefix("Use 2 pt for code pairs, otherwise ")
        .unwrap();
    let fixed = match fallback {
        "Board::gap." => None,
        value => Some(value.strip_suffix(" pt.").unwrap().parse::<u8>().unwrap()),
    };
    let mut board = crate::desktop::Board::default();
    let mut violations = Vec::new();
    for viewport in [849., 850., 851., 1200.] {
        for compact in [false, true] {
            for gap in [None, Some(4), Some(6), Some(8)] {
                board.viewport = viewport;
                board.look.compact = compact;
                board.look.gap = gap;
                let original = board.gap();
                let other = fixed.map_or(original, f32::from);
                if other != original {
                    for pair in ["code/chat", "chat/code", "chat/chat"] {
                        violations.push(format!(
                            "{pair} at width {viewport} compact={compact} gap={gap:?} ({original} → {other} pt)"
                        ));
                    }
                }
            }
        }
    }
    violations
}

#[test]
fn namespace_maps_only_observed_agent_directories_within_the_same_boot() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let mut i = crate::agent_bridge::tests::mock_live_instance("a", "/agent/8", "/agent/8");
        i.snap.processes = vec![crate::model::ProcessNode {
            pid: 8,
            agent_path: "/agent/8".into(),
            status: "running".into(),
            title: "Root".into(),
            parent_pid: None,
        }];
        store.instances.set(vec![i]);
        assert_eq!(
            store.live_agent("a", "/agent/root").as_deref(),
            Some("/agent/8")
        );
        assert!(store.live_agent("b", "/agent/8").is_none());
        assert!(store.live_agent("a", "/agent/8/machine").is_none());
        store
            .instances
            .update(|v| v[0].snap.processes[0].status = "exited".into());
        assert!(store.live_agent("a", "/agent/8").is_none());
    });
}
#[test]
fn history_focus_matches_one_fresh_root_even_with_duplicate_pids() {
    use crate::agent_bridge::tests::mock_live_instance;
    use nsh_ui_sdk::AgentCoreHarness;
    let live = |boot: &str, project: &str, id: &str| {
        let mut i = mock_live_instance(boot, "/agent/8", "/agent/8");
        i.snap.observed = Some(std::time::Instant::now());
        i.snap.project_root = Some(crate::work::ProjectRoot {
            boot_id: boot.into(),
            project_key: project.into(),
            root_pid: 8,
            root_rollout_id: Some(id.into()),
        });
        i.snap.processes.push(crate::model::ProcessNode {
            pid: 8,
            agent_path: "/agent/8".into(),
            status: "running".into(),
            title: "Root".into(),
            parent_pid: None,
        });
        i
    };
    let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.instances.set(vec![
            live("a", "p", "first"),
            live("b", "p", "second"),
            live("c", "other", "second"),
        ]);
        assert_eq!(
            owner(store, "a", "second"),
            Some(("b".into(), "/agent/8".into()))
        );
        store.instances.update(|v| v.push(live("d", "p", "second")));
        assert!(owner(store, "a", "second").is_none());
        store.instances.update(|v| {
            v.pop();
            v[1].snap.observed = None;
        });
        assert!(owner(store, "a", "second").is_none());
    });
}

#[test]
fn history_filters_and_refuses_other_projects_or_current_rollout() {
    let mut c = Catalog {
        active_project_fingerprint: Some("bound-a".into()),
        entries: vec![Entry {
            goal_snippet: "Fix Tape".into(),
            project_label: Some("My Alan".into()),
            updated_at: "2026-12-08".into(),
            rollout_id: "old".into(),
            project_fingerprint: Some("bound-a".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(c.entries[0].matches("alan tape 12-08 OLD"));
    assert!(!c.entries[0].matches("other tape"));
    assert!(c.entries[0].summary().contains("My Alan"));
    c.entries[0].project_label = Some("Alan\nOther".into());
    assert!(!c.entries[0].summary().contains("Alan"));
    assert!(!c.entries[0].matches("Other"));
    c.entries[0].project_label = None;
    assert!(c.entries[0].matches("tape 12-08 OLD"));
    assert!(!c.entries[0].matches("alan"));
    assert!(!c.resumable("old"));
    c.entries[0].live = Some(true);
    assert!(c.entries[0].summary().contains("Live elsewhere"));
    assert!(!c.resumable("old"));
    c.entries[0].live = Some(false);
    assert!(c.resumable("old"));
    let legacy: Catalog = serde_json::from_str(r#"{"entries":[]}"#).unwrap();
    assert_eq!(legacy.coverage, HistoryCoverage::Unknown);
    c.coverage = HistoryCoverage::Unavailable;
    assert!(!c.resumable("old"));
    c.coverage = HistoryCoverage::Partial;
    assert!(c.title().contains("Partial results"));
    assert!(c.resumable("old"));
    assert!(!c.resumable("unknown"));
    c.current_rollout_id = Some("old".into());
    assert!(!c.resumable("old"));
    c.current_rollout_id = None;
    c.active_project_fingerprint = Some("bound-b".into());
    assert!(!c.resumable("old"));
}

#[test]
fn missing_project_receipt_preserves_draft_focus_and_does_not_launch() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let instance =
            crate::agent_bridge::tests::mock_live_instance("boot", "/agent/7", "/agent/1");
        store.instances.set(vec![instance]);
        store.focus.set(Some("boot".into()));
        store.draft.set("unsent".into());
        let before = store.focused().unwrap().agent_path();
        store.independent(Some(("boot".into(), "unverified".into())));
        assert_eq!(store.focused().unwrap().agent_path(), before);
        assert_eq!(store.draft.get(), "unsent");
        assert!(store.waking_projects.with_untracked(|set| set.is_empty()));
        assert!(store.scoped_workstreams.with(|list| list.is_empty()));
        assert!(
            store
                .toast
                .get()
                .is_some_and(|(msg, ok)| !ok && msg.contains("scope"))
        );
    });
}
