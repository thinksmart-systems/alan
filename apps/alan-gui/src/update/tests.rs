use super::*;
use crate::agent_bridge::tests::mock_live_instance;
use crate::desktop::Target;
use crate::model::{Activity, Message, PendingRequest, ProcessNode, Role};
use crate::submissions::InputWrite;
use nsh_ui_sdk::AgentCoreHarness;

fn sample_report(channel: &str, current: &str, target: &str, avail: bool) -> UpdateReport {
    UpdateReport {
        channel: channel.into(),
        current_version: current.into(),
        target_version: target.into(),
        update_available: avail,
        updated: false,
        app_current_version: Some(current.into()),
        app_update_available: avail,
        app_updated: false,
        app_path: Some("/Applications/Alan.app".into()),
        release_url: Some("https://github.com/thinksmart-systems/alan/releases/tag/beta".into()),
    }
}

fn idle_managed_instance(boot: &str) -> crate::state::Instance {
    let mut inst = mock_live_instance(boot, "/agent/8", "/agent/8");
    inst.managed = true;
    inst.snap.activity = Activity::Idle;
    inst.snap.observed = Some(Instant::now());
    inst.snap.peers_observed = Some(Instant::now());
    inst.snap.census_complete = true;
    inst.snap.requests_complete = true;
    inst.snap.queue.known = true;
    inst.snap.queue.revision = 1;
    if inst.snap.processes.is_empty() {
        inst.snap.processes.push(ProcessNode {
            pid: 8,
            agent_path: "/agent/8".into(),
            status: "running".into(),
            parent_pid: None,
            title: "Root".into(),
        });
    }
    inst
}

#[test]
fn update_policy_parses_and_defaults_to_manual() {
    assert_eq!(UpdatePolicy::default(), UpdatePolicy::Manual);
    assert_eq!(UpdatePolicy::parse("manual"), Some(UpdatePolicy::Manual));
    assert_eq!(
        UpdatePolicy::parse("auto_when_idle"),
        Some(UpdatePolicy::AutoWhenIdle)
    );
    assert_eq!(
        UpdatePolicy::parse("AUTO-WHEN-IDLE"),
        Some(UpdatePolicy::AutoWhenIdle)
    );
    assert_eq!(UpdatePolicy::parse("unknown"), None);
    assert_eq!(UpdatePolicy::Manual.as_str(), "manual");
    assert_eq!(UpdatePolicy::AutoWhenIdle.as_str(), "auto_when_idle");
}

#[test]
fn check_outcome_ignores_stale_sequence_and_channel_mismatch() {
    let mut st = UpdateState {
        channel: ReleaseChannel::Beta,
        check_seq: 2,
        checking: true,
        ..Default::default()
    };
    let stale = sample_report("stable", "0.1.12", "0.1.13", true);
    assert!(
        st.apply_check_outcome(1, ReleaseChannel::Stable, true, Ok(stale))
            .is_none()
    );
    assert!(st.checking);
    assert!(st.notice.is_none());

    let fresh = sample_report("beta", "0.1.13-beta.1", "0.1.13-beta.2", true);
    let toast = st.apply_check_outcome(2, ReleaseChannel::Beta, false, Ok(fresh));
    assert!(toast.is_none());
    assert!(!st.checking);
    assert_eq!(st.current_version, "0.1.13-beta.1");
    assert_eq!(
        st.notice.as_ref().map(|n| n.latest_version.as_str()),
        Some("0.1.13-beta.2")
    );
}

#[test]
fn install_outcome_sets_applied_version_and_clears_notice() {
    let mut st = UpdateState {
        channel: ReleaseChannel::Beta,
        applying: true,
        notice: Some(UpdateNotice {
            latest_version: "0.1.13-beta.2".into(),
            channel: ReleaseChannel::Beta,
            release_url: None,
        }),
        ..Default::default()
    };
    let mut rep = sample_report("beta", "0.1.13-beta.1", "0.1.13-beta.2", true);
    rep.updated = true;
    rep.app_updated = true;
    let (msg, ok) = st.apply_install_outcome(Ok(rep));
    assert!(ok);
    assert!(msg.contains("0.1.13-beta.2"));
    assert!(!st.applying);
    assert!(st.notice.is_none());
    assert_eq!(st.applied_version.as_deref(), Some("0.1.13-beta.2"));
    assert_eq!(
        st.applied_app_path.as_deref(),
        Some(Path::new("/Applications/Alan.app"))
    );
}

#[test]
fn resolve_target_app_bundle_prefers_reported_then_exe_ancestor() {
    let root = std::env::temp_dir().join(format!("alan-gui-update-test-{}", std::process::id()));
    let app = root.join("Alan.app");
    let exe = app.join("Contents/MacOS/alan-gui");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, b"").unwrap();
    assert_eq!(
        resolve_target_app_bundle(Some(&app), None, None),
        Some(app.clone())
    );
    assert_eq!(resolve_target_app_bundle(None, Some(&exe), None), Some(app));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn channel_switches_serialize_and_discard_stale_completions() {
    let mut st = UpdateState::default();
    assert_eq!(
        st.request_channel_switch(ReleaseChannel::Beta),
        Some((1, ReleaseChannel::Beta))
    );
    assert_eq!(st.request_channel_switch(ReleaseChannel::Stable), None);
    assert_eq!(st.channel, ReleaseChannel::Stable);
    assert_eq!(st.pending_channel, Some(ReleaseChannel::Stable));

    let beta_rep = ChannelReport {
        channel: "beta".into(),
        binary_version: Some("0.1.13-beta.1".into()),
        switch_pending: false,
    };
    assert_eq!(
        st.finish_channel_switch(1, Ok(beta_rep)),
        Ok(Some((2, ReleaseChannel::Stable)))
    );
    assert_eq!(st.channel, ReleaseChannel::Stable);
    assert!(st.channel_switching);

    let stable_rep = ChannelReport {
        channel: "stable".into(),
        binary_version: Some("0.1.12".into()),
        switch_pending: false,
    };
    assert_eq!(st.finish_channel_switch(2, Ok(stable_rep)), Ok(None));
    assert_eq!(st.channel, ReleaseChannel::Stable);
    assert!(!st.channel_switching);
}

#[test]
fn idle_blockers_fail_closed_across_all_owner_backed_conditions() {
    let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        // Clean empty store is globally idle.
        assert!(is_globally_idle(store));
        assert!(idle_blockers(store).is_empty());

        // Live managed idle host with fresh snapshot is globally idle.
        store.instances.set(vec![idle_managed_instance("b1")]);
        assert!(is_globally_idle(store));

        // 1. Running managed host blocks.
        store
            .instances
            .update(|l| l[0].snap.activity = Activity::Running);
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("running agent"))
        );
        store
            .instances
            .update(|l| l[0].snap.activity = Activity::Idle);
        assert!(is_globally_idle(store));

        // 2. Waking project and restoring workspace block.
        store.waking_projects.update(|s| {
            s.insert(PathBuf::from("/tmp/proj-a"));
        });
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("starting host"))
        );
        store.waking_projects.update(|s| s.clear());
        store.restoring_inflight.set(1);
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("restoring workspace"))
        );
        store.restoring_inflight.set(0);
        assert!(is_globally_idle(store));

        // 3. Queued pending submissions and in-flight writes block.
        store.instances.update(|l| {
            l[0].snap.queue.pending_submission_ids.push("sub-1".into());
        });
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("queued/waiting"))
        );
        store.instances.update(|l| {
            l[0].snap.queue.pending_submission_ids.clear();
            l[0].writes.push(InputWrite {
                agent: "/agent/8".into(),
                id: "w-1".into(),
                preview: "hello".into(),
                observation_digest: None,
                uncertain: false,
                admitted: true,
                steer: false,
                creation: None,
            });
        });
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("pending submission"))
        );
        store.instances.update(|l| l[0].writes.clear());
        assert!(is_globally_idle(store));

        // 4. Idle top-level scoped session (`parent_pid: None`) does not block;
        //    active delegated child agent (`parent_pid: Some(_)`) does block.
        store.instances.update(|l| {
            l[0].snap.processes.push(ProcessNode {
                pid: 10,
                agent_path: "/agent/10".into(),
                status: "running".into(),
                parent_pid: None,
                title: "Scoped".into(),
            });
            let queue = alan_agent_protocol::UiQueueSnapshot {
                known: true,
                revision: 1,
                ..Default::default()
            };
            l[0].snap.peers.push(crate::client::Peer {
                pending_origin: None,
                observed_node: None,
                continuity: None,
                external_progress: None,
                path: "/agent/10".into(),
                activity: Activity::Idle,
                queue,
                delegation: None,
                requests_complete: true,
                messages: Vec::new(),
                requests: Vec::new(),
            });
        });
        assert!(is_globally_idle(store));
        store.instances.update(|l| {
            l[0].snap.processes.push(ProcessNode {
                pid: 9,
                agent_path: "/agent/9".into(),
                status: "running".into(),
                parent_pid: Some(8),
                title: "Worker".into(),
            });
        });
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("active child"))
        );
        store.instances.update(|l| {
            l[0].snap.processes.retain(|p| p.pid == 8);
            l[0].snap.peers.clear();
        });
        assert!(is_globally_idle(store));

        // 5. Pending Needs You request blocks.
        store.instances.update(|l| {
            l[0].snap
                .requests
                .push(PendingRequest::from_files("r1", "confirm", "Approve?", ""));
        });
        assert!(idle_blockers(store).iter().any(|b| b.contains("Needs You")));
        store.instances.update(|l| l[0].snap.requests.clear());
        assert!(is_globally_idle(store));

        // 6. Active external delegation (`takeover`) blocks; `held` does not.
        store.instances.update(|l| {
            l[0].snap.delegation = Some(("held", 1));
        });
        assert!(is_globally_idle(store));
        store.instances.update(|l| {
            l[0].snap.delegation = Some(("takeover", 2));
        });
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("external delegation"))
        );
        store.instances.update(|l| l[0].snap.delegation = None);
        assert!(is_globally_idle(store));

        // 7. Unsent drafts (composer, answer, background tile) block.
        store.draft.set("unsent prompt".into());
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("unsent draft"))
        );
        store.draft.set(String::new());
        store.answer_draft.set("yes".into());
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("unsent draft"))
        );
        store.answer_draft.set(String::new());
        store.restore_draft(
            Target::Agent("b1".into(), "/agent/8".into()),
            "saved tile draft".into(),
            vec![],
        );
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("unsent draft"))
        );
        store.remove_boot("b1");
        assert!(is_globally_idle(store));

        // 8. Non-empty ephemeral managed session blocks; empty ephemeral does not.
        let mut eph = idle_managed_instance("eph-1");
        eph.ephemeral = true;
        store.instances.set(vec![eph]);
        assert!(is_globally_idle(store));
        store.instances.update(|l| {
            l[0].snap.messages.push(Message {
                frame: None,
                source: None,
                submission_id: None,
                output: None,
                role: Role::User,
                text: "ephemeral note".into(),
            });
        });
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("ephemeral session"))
        );

        // 9. Stale/incomplete snapshot fails closed.
        let mut stale = idle_managed_instance("b2");
        stale.snap.observed = Some(Instant::now() - crate::worker::HEARTBEAT * 5);
        store.instances.set(vec![stale]);
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("status incomplete"))
        );

        // 10. Unsaved settings/modal form drafts and open forms block idle.
        store.instances.set(vec![]);
        assert!(is_globally_idle(store));
        store.quartermaster.update(|qm| {
            qm.mcp_json_draft = r#"{"mcpServers":{"demo":{}}}"#.into();
        });
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("unsent draft"))
        );
        store.quartermaster.update(|qm| qm.mcp_json_draft.clear());
        store.workstream_form_open.set(true);
        assert!(idle_blockers(store).iter().any(|b| b.contains("open form")));
        store.workstream_form_open.set(false);
        store.open_prompt.set(Some((
            PathBuf::from("/tmp/proj"),
            crate::host_runner::LaunchMode::Fresh,
            crate::host_runner::Posture::Governed,
        )));
        assert!(idle_blockers(store).iter().any(|b| b.contains("open form")));
        store.open_prompt.set(None);
        store.settings_open.set(true);
        store.settings_tab.set(crate::state::SettingsTab::Routing);
        store.custom_endpoint_form_open.set(true);
        assert!(idle_blockers(store).iter().any(|b| b.contains("open form")));
        store.custom_endpoint_form_open.set(false);
        store.settings_open.set(false);
        assert!(is_globally_idle(store));
    });
}

#[test]
fn debounce_and_defer_transitions_reset_on_activity() {
    let mut st = UpdateState {
        policy: UpdatePolicy::Manual,
        notice: Some(UpdateNotice {
            latest_version: "0.2.0".into(),
            channel: ReleaseChannel::Stable,
            release_url: None,
        }),
        ..Default::default()
    };
    let t0 = Instant::now();
    let debounce = Duration::from_secs(20);

    // Manual policy without defer never auto-starts.
    assert_eq!(
        st.step_idle_update(true, t0, debounce),
        (IdleUpdateAction::None, false)
    );
    assert!(!st.is_deferred_update());

    // One-time "Update when idle" arms deferred update.
    st.queue_deferred_update();
    assert!(st.is_deferred_update());
    assert_eq!(
        st.step_idle_update(true, t0, debounce),
        (IdleUpdateAction::Wait(debounce), true)
    );
    assert_eq!(
        st.step_idle_update(true, t0 + Duration::from_secs(10), debounce),
        (IdleUpdateAction::Wait(Duration::from_secs(10)), false)
    );

    // Activity at +15s resets the quiet window.
    assert_eq!(
        st.step_idle_update(false, t0 + Duration::from_secs(15), debounce),
        (IdleUpdateAction::None, true)
    );
    assert!(st.idle_since.is_none());

    // Becoming idle again at +18s requires a fresh full 20s quiet window.
    let t1 = t0 + Duration::from_secs(18);
    assert_eq!(
        st.step_idle_update(true, t1, debounce),
        (IdleUpdateAction::Wait(debounce), true)
    );
    assert_eq!(
        st.step_idle_update(true, t1 + Duration::from_secs(19), debounce),
        (IdleUpdateAction::Wait(Duration::from_secs(1)), false)
    );
    assert_eq!(
        st.step_idle_update(true, t1 + Duration::from_secs(20), debounce),
        (IdleUpdateAction::StartApply, false)
    );

    // Under AutoWhenIdle, cancelling deferred pauses auto-update for this version.
    st.policy = UpdatePolicy::AutoWhenIdle;
    st.cancel_deferred_update();
    assert!(!st.is_deferred_update());
    assert_eq!(st.auto_paused_version.as_deref(), Some("0.2.0"));
    assert_eq!(
        st.step_idle_update(true, t1 + Duration::from_secs(30), debounce),
        (IdleUpdateAction::None, false)
    );
}

#[test]
fn holds_restart_when_work_resumes_during_install() {
    let mut st = UpdateState {
        policy: UpdatePolicy::AutoWhenIdle,
        notice: Some(UpdateNotice {
            latest_version: "0.2.0".into(),
            channel: ReleaseChannel::Stable,
            release_url: None,
        }),
        ..Default::default()
    };
    let t0 = Instant::now();
    let debounce = Duration::from_secs(20);

    // Idle for 20s -> triggers StartApply.
    assert_eq!(
        st.step_idle_update(true, t0, debounce),
        (IdleUpdateAction::Wait(debounce), true)
    );
    assert_eq!(
        st.step_idle_update(true, t0 + debounce, debounce),
        (IdleUpdateAction::StartApply, false)
    );

    // Simulate install starting.
    st.applying = true;
    st.auto_apply_in_flight = true;

    // New work starts while downloading/installing -> clears idle_since.
    assert_eq!(
        st.step_idle_update(false, t0 + Duration::from_secs(22), debounce),
        (IdleUpdateAction::None, true)
    );
    assert!(st.idle_since.is_none());

    // Install finishes while work is still active -> sets pending_auto_restart, holds restart.
    let mut rep = sample_report("stable", "0.1.12", "0.2.0", true);
    rep.updated = true;
    rep.app_updated = true;
    let (toast, ok) = st.apply_install_outcome(Ok(rep));
    assert!(ok);
    assert!(toast.contains("restarting when idle"));
    assert!(st.pending_auto_restart);
    assert_eq!(st.applied_version.as_deref(), Some("0.2.0"));
    assert_eq!(
        st.step_idle_update(false, t0 + Duration::from_secs(25), debounce),
        (IdleUpdateAction::None, false)
    );

    // Work finishes at +40s -> waits fresh 20s quiet window before TriggerRestart.
    let t_idle_again = t0 + Duration::from_secs(40);
    assert_eq!(
        st.step_idle_update(true, t_idle_again, debounce),
        (IdleUpdateAction::Wait(debounce), true)
    );
    assert_eq!(
        st.step_idle_update(true, t_idle_again + Duration::from_secs(19), debounce),
        (IdleUpdateAction::Wait(Duration::from_secs(1)), false)
    );
    assert_eq!(
        st.step_idle_update(true, t_idle_again + debounce, debounce),
        (IdleUpdateAction::TriggerRestart, true)
    );
    assert!(!st.pending_auto_restart);
}

#[test]
fn restarts_immediately_when_idle_persisted_throughout_install() {
    let mut st = UpdateState {
        policy: UpdatePolicy::AutoWhenIdle,
        notice: Some(UpdateNotice {
            latest_version: "0.2.0".into(),
            channel: ReleaseChannel::Stable,
            release_url: None,
        }),
        ..Default::default()
    };
    let t0 = Instant::now();
    let debounce = Duration::from_secs(20);

    let _ = st.step_idle_update(true, t0, debounce);
    assert_eq!(
        st.step_idle_update(true, t0 + debounce, debounce),
        (IdleUpdateAction::StartApply, false)
    );
    st.applying = true;
    st.auto_apply_in_flight = true;

    // Remained globally idle throughout download.
    assert_eq!(
        st.step_idle_update(true, t0 + Duration::from_secs(23), debounce),
        (IdleUpdateAction::None, false)
    );

    let mut rep = sample_report("stable", "0.1.12", "0.2.0", true);
    rep.updated = true;
    rep.app_updated = true;
    let (_, ok) = st.apply_install_outcome(Ok(rep));
    assert!(ok);
    assert!(st.pending_auto_restart);

    // Since quiet window was never broken, TriggerRestart fires right away.
    assert_eq!(
        st.step_idle_update(true, t0 + Duration::from_secs(25), debounce),
        (IdleUpdateAction::TriggerRestart, true)
    );
}

#[test]
fn arms_debounce_timer_when_work_finishes_mid_install_before_apply_completes() {
    let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.update.update(|st| {
            st.policy = UpdatePolicy::AutoWhenIdle;
            st.applying = true;
            st.auto_apply_in_flight = true;
            st.idle_since = None;
        });

        // Work finishes while `applying` is still true -> sets `idle_since` without arming a timer.
        store.evaluate_idle_update(true, false);
        assert!(store.update.with_untracked(|st| st.idle_since.is_some()));
        assert!(!store.idle_update_timer.with(|(_, armed)| *armed));

        // Install completes -> sets `pending_auto_restart = true` with `idle_since` already set.
        let mut rep = sample_report("stable", "0.1.12", "0.2.0", true);
        rep.updated = true;
        rep.app_updated = true;
        store.update.update(|st| {
            let _ = st.apply_install_outcome(Ok(rep));
        });
        assert!(store.update.with_untracked(|st| st.pending_auto_restart));

        // Evaluating idle now MUST arm the debounce timer even though `idle_since` was already Some.
        store.evaluate_idle_update(true, false);
        assert!(store.idle_update_timer.with(|(_, armed)| *armed));

        // Activity disarms the timer and clears `idle_since`.
        store.evaluate_idle_update(false, false);
        assert!(!store.idle_update_timer.with(|(_, armed)| *armed));
        assert!(store.update.with_untracked(|st| st.idle_since.is_none()));
    });
}

#[test]
fn quartermaster_mcp_draft_blocks_idle_until_cleared() {
    let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let submitted = r#"{"mcpServers":{"demo":{}}}"#;
        store.quartermaster.update(|qm| {
            qm.mcp_json_draft = submitted.into();
        });
        assert!(!is_globally_idle(store));

        store.quartermaster.update(|qm| qm.mcp_json_draft.clear());
        assert!(
            store
                .quartermaster
                .with_untracked(|qm| qm.mcp_json_draft.is_empty())
        );
        assert!(is_globally_idle(store));
    });
}

#[test]
fn idle_blockers_cover_companion_workstation_browser_remote_and_attached_vm_or_remote_work() {
    let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        assert!(is_globally_idle(store));

        // Companion active or activating blocks.
        store
            .companion
            .update(|c| c.tier = crate::companion::CompanionTier::Tier1ReadOnly);
        assert!(idle_blockers(store).iter().any(|b| b.contains("Companion")));
        store.companion.update(|c| {
            c.tier = crate::companion::CompanionTier::Off;
            c.activating = true;
        });
        assert!(idle_blockers(store).iter().any(|b| b.contains("Companion")));
        store.companion.update(|c| c.activating = false);
        assert!(is_globally_idle(store));

        // Busy Workstation VM operation blocks.
        store.workstation.update(|w| {
            w.begin_operation(crate::workstation::WorkstationOperation::Boot);
        });
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("Workstation VM"))
        );
        store.workstation.update(|w| {
            w.cancel_in_flight();
        });
        assert!(is_globally_idle(store));

        // Open Browser Takeover viewport blocks.
        store.browser.update(|b| b.open = true);
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("Browser Takeover"))
        );
        store.browser.update(|b| b.open = false);
        assert!(is_globally_idle(store));

        // Remote operations and remote attachments block.
        store.remote.update(|r| r.begin_op());
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("Remote operation"))
        );
        store.remote.update(|r| r.finish_op());
        assert!(is_globally_idle(store));

        store
            .remote
            .update(|r| r.begin_attach("peer-1", "Mac Studio", None));
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("remote attachment"))
        );
        store.remote.update(|r| {
            r.remove_attachment_for_peer("peer-1");
        });
        assert!(is_globally_idle(store));

        // Active work on an attached unmanaged Local VM instance blocks.
        let mut vm_inst = idle_managed_instance("boot-vm-idle");
        vm_inst.managed = false;
        vm_inst.snap.activity = Activity::Running;
        store.workstation.update(|w| {
            w.status = Some(crate::workstation::WorkstationStatusReport {
                boot_id: Some("boot-vm-idle".into()),
                ..Default::default()
            });
        });
        store.instances.set(vec![vm_inst]);
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("running agent"))
        );
        store
            .instances
            .update(|list| list[0].snap.activity = Activity::Idle);
        assert!(is_globally_idle(store));

        // Active work on an attached unmanaged remote_proxy instance blocks.
        let mut remote_inst = idle_managed_instance("boot-rem-1");
        remote_inst.managed = false;
        remote_inst.candidate.status.owner_kind = "remote_proxy".into();
        remote_inst.snap.activity = Activity::Running;
        store.instances.set(vec![remote_inst]);
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("running agent"))
        );
    });
}

#[test]
fn failed_install_with_notice_prioritizes_error_over_available_status() {
    let mut st = UpdateState {
        current_version: "0.2.0".into(),
        applying: true,
        notice: Some(UpdateNotice {
            latest_version: "0.2.1".into(),
            channel: ReleaseChannel::Stable,
            release_url: None,
        }),
        ..Default::default()
    };
    let (_, ok) = st.apply_install_outcome(Err("checksum mismatch".into()));
    assert!(!ok);
    assert!(st.notice.is_some());
    assert!(st.last_error.is_some());
    assert_eq!(st.popover_phase(), UpdatePopoverPhase::Failed);
    assert!(st.compact_version_status().contains("Update failed"));
    assert!(st.subtitle().contains("update failed: checksum mismatch"));

    st.last_error = None;
    assert_eq!(st.popover_phase(), UpdatePopoverPhase::Available);
}

#[test]
fn quartermaster_and_memory_drafts_open_forms_and_mutations_block_idle() {
    use crate::quartermaster::QuartermasterSection;
    use crate::quartermaster::phase2_types::{StagedPackageReviewDto, TapMetaDoc};
    use crate::quartermaster::types::StagePreviewItem;

    let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        assert!(is_globally_idle(store));

        // Every Quartermaster & Memory input draft blocks auto-restart until cleared.
        type DraftCase = (&'static str, fn(&Store), fn(&Store));
        let draft_cases: [DraftCase; 9] = [
            (
                "install_dir_draft",
                |s| {
                    s.quartermaster
                        .update(|qm| qm.install_dir_draft = "/tmp/pkg".into())
                },
                |s| s.quartermaster.update(|qm| qm.install_dir_draft.clear()),
            ),
            (
                "install_name_draft",
                |s| {
                    s.quartermaster
                        .update(|qm| qm.install_name_draft = "my-pkg".into())
                },
                |s| s.quartermaster.update(|qm| qm.install_name_draft.clear()),
            ),
            (
                "secret_draft",
                |s| {
                    s.quartermaster
                        .update(|qm| qm.secret_draft = "sk-test".into())
                },
                |s| s.quartermaster.update(|qm| qm.secret_draft.clear()),
            ),
            (
                "search_query",
                |s| {
                    s.quartermaster
                        .update(|qm| qm.search_query = "github".into())
                },
                |s| s.quartermaster.update(|qm| qm.search_query.clear()),
            ),
            (
                "stage_preview",
                |s| {
                    s.quartermaster.update(|qm| {
                        qm.stage_preview.push(StagePreviewItem {
                            package_id: "demo".into(),
                            ..Default::default()
                        });
                    })
                },
                |s| s.quartermaster.update(|qm| qm.stage_preview.clear()),
            ),
            (
                "discover_query",
                |s| {
                    s.quartermaster
                        .update(|qm| qm.phase2.discover_query = "linear".into())
                },
                |s| {
                    s.quartermaster
                        .update(|qm| qm.phase2.discover_query.clear())
                },
            ),
            (
                "tap_alias_draft",
                |s| {
                    s.quartermaster
                        .update(|qm| qm.phase2.tap_alias_draft = "team".into())
                },
                |s| {
                    s.quartermaster
                        .update(|qm| qm.phase2.tap_alias_draft.clear())
                },
            ),
            (
                "tap_url_draft",
                |s| {
                    s.quartermaster.update(|qm| {
                        qm.phase2.tap_url_draft = "https://example.org/tap.git".into();
                    })
                },
                |s| s.quartermaster.update(|qm| qm.phase2.tap_url_draft.clear()),
            ),
            (
                "memory_query",
                |s| s.memory.update(|m| m.query = "architecture".into()),
                |s| s.memory.update(|m| m.query.clear()),
            ),
        ];
        for (label, set_fn, clear_fn) in draft_cases {
            set_fn(&store);
            assert!(
                idle_blockers(store)
                    .iter()
                    .any(|b| b.contains("unsent draft")),
                "{label} must block idle restart as unsent draft"
            );
            clear_fn(&store);
            assert!(
                is_globally_idle(store),
                "clearing {label} should restore idle"
            );
        }

        // Open Quartermaster forms/prompts block idle restart.
        store.quartermaster.update(|qm| qm.install_open = true);
        assert!(idle_blockers(store).iter().any(|b| b.contains("open form")));
        store.quartermaster.update(|qm| qm.install_open = false);

        store
            .quartermaster
            .update(|qm| qm.secret_target_id = Some("github-token".into()));
        assert!(idle_blockers(store).iter().any(|b| b.contains("open form")));
        store.quartermaster.update(|qm| qm.secret_target_id = None);

        store.quartermaster.update(|qm| {
            qm.phase2.pending_tofu = Some(TapMetaDoc {
                alias: "community".into(),
                pending_tofu: true,
                ..Default::default()
            });
        });
        assert!(idle_blockers(store).iter().any(|b| b.contains("open form")));
        store
            .quartermaster
            .update(|qm| qm.phase2.pending_tofu = None);

        store.quartermaster_open.set(true);
        store.quartermaster.update(|qm| {
            qm.phase2.section = QuartermasterSection::Reviews;
            qm.phase2.staged_reviews.push(StagedPackageReviewDto {
                staged_id: "stg-1".into(),
                package_id: "linear".into(),
                ..Default::default()
            });
        });
        assert!(idle_blockers(store).iter().any(|b| b.contains("open form")));
        store.quartermaster_open.set(false);
        store
            .quartermaster
            .update(|qm| qm.phase2.staged_reviews.clear());

        // In-flight Quartermaster mutation blocks idle restart.
        store.quartermaster.update(|qm| qm.mutating = true);
        assert!(
            idle_blockers(store)
                .iter()
                .any(|b| b.contains("Quartermaster operation"))
        );
        store.quartermaster.update(|qm| qm.mutating = false);
        assert!(is_globally_idle(store));
    });
}
