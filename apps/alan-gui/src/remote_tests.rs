//! Headless UI and state unit tests for Settings → Remote (`ADR-0072` M2).
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "unit tests fail fast on unexpected state"
)]

use nsh_core::prelude::view;
use nsh_ui_sdk::AgentChoice;
use nsh_ui_sdk::nsh_ui_agent::{AgentSnapshotOptions, AgentStep, REDACTED};
use serde_json::{Value, json};

use super::*;
use crate::agent_bridge::{ids, install_agent_bridge};
use crate::host_runner::{Posture, build_canonical_host_args_with_remote};
use crate::state::{SettingsTab, Store};
use crate::worker::Update;

fn sample_peer(id: &str, label: &str, role: &str) -> PairedPeerDto {
    PairedPeerDto {
        peer_id: id.into(),
        device_label: label.into(),
        relay_url: Some("https://relay.example.com".into()),
        direct_addrs: vec!["127.0.0.1:4433".into()],
        paired_at: "2026-12-23T00:00:00Z".into(),
        last_seen_at: Some("2026-12-23T01:00:00Z".into()),
        role: role.into(),
    }
}

fn sample_token() -> PairingTokenDto {
    PairingTokenDto {
        token:
            "alan-pair-v1:node1234:0123456789abcdef0123456789abcdef:https%3A%2F%2Frelay.example.com"
                .into(),
        role: "standard".into(),
        host_node_id: "node1234567890abcdef".into(),
        relay_hint: Some("https://relay.example.com".into()),
        ttl_secs: 300,
        qr_size: 29,
        qr_svg_path: "M0 0h7v1h-7zM0 1h1v1h-1z".into(),
    }
}

#[test]
fn reachability_toggle_tracks_sleep_guard_paired_count_and_clears_qr_when_disabled() {
    let mut state = RemoteState::default();
    assert!(!state.status.enabled);
    assert_eq!(state.status.sleep_assertion, SleepGuardState::Disabled);
    assert_eq!(state.paired_peer_count(), 0);

    let peers = vec![
        sample_peer("peer-air-111122223333", "macbook-air", "standard"),
        sample_peer("peer-ios-444455556666", "morris-iphone", "owner_mobile"),
    ];
    state.apply_status_and_peers(
        RemoteStatusReport {
            host_running: true,
            enabled: true,
            node_id: Some("host-node-abcdef".into()),
            sleep_assertion: SleepGuardState::Active,
            connected_peers: vec!["peer-air-111122223333".into()],
            active_lease_count: 1,
            paired_peer_count: 0,
        },
        RemotePeersReport {
            node_id: Some("host-node-abcdef".into()),
            peers,
        },
    );
    assert!(state.status.enabled);
    assert_eq!(state.status.sleep_assertion.label(), "Awake on AC");
    assert_eq!(state.paired_peer_count(), 2);
    assert!(state.is_peer_connected("peer-air-111122223333"));
    assert!(!state.is_peer_connected("peer-ios-444455556666"));

    // Power transition to battery updates sleep guard truthfully.
    state.apply_reachability_toggled(RemoteStatusReport {
        host_running: true,
        enabled: true,
        node_id: Some("host-node-abcdef".into()),
        sleep_assertion: SleepGuardState::SkippedOnBattery,
        connected_peers: vec!["peer-air-111122223333".into()],
        active_lease_count: 1,
        paired_peer_count: 2,
    });
    assert_eq!(
        state.status.sleep_assertion.label(),
        "On battery (sleep allowed)"
    );

    // Active pairing token is displayed while enabled and cleared immediately when disabled.
    state.apply_pairing_token(sample_token());
    assert!(state.pairing.is_some());
    assert!(
        state
            .pairing
            .as_ref()
            .unwrap()
            .cli_join_command()
            .contains("alan remote pair --join")
    );

    state.apply_reachability_toggled(RemoteStatusReport {
        host_running: true,
        enabled: false,
        node_id: Some("host-node-abcdef".into()),
        sleep_assertion: SleepGuardState::Disabled,
        connected_peers: Vec::new(),
        active_lease_count: 0,
        paired_peer_count: 2,
    });
    assert!(!state.status.enabled);
    assert_eq!(state.status.sleep_assertion, SleepGuardState::Disabled);
    assert!(state.pairing.is_none());
    assert_eq!(state.paired_peer_count(), 2);

    assert_eq!(
        build_canonical_host_args_with_remote(Posture::Smart, true),
        vec!["host", "serve", "--smart", "--remote"]
    );
    assert_eq!(
        build_canonical_host_args_with_remote(Posture::Governed, false),
        vec!["host", "serve"]
    );
}

#[test]
fn peer_revocation_removes_peer_updates_counts_and_returns_attached_boot_for_detach() {
    let mut state = RemoteState::default();
    state.apply_status_and_peers(
        RemoteStatusReport {
            host_running: true,
            enabled: true,
            node_id: Some("host-node".into()),
            sleep_assertion: SleepGuardState::Active,
            connected_peers: vec!["peer-a".into(), "peer-b".into()],
            active_lease_count: 2,
            paired_peer_count: 2,
        },
        RemotePeersReport {
            node_id: Some("host-node".into()),
            peers: vec![
                sample_peer("peer-a", "Office Studio", "standard"),
                sample_peer("peer-b", "Travel Air", "standard"),
            ],
        },
    );
    state.apply_attach_ready(
        "peer-a",
        "Office Studio",
        "boot-remote-a".into(),
        "lease-1".into(),
        42,
        "direct".into(),
    );
    state.apply_attach_ready(
        "peer-b",
        "Travel Air",
        "boot-remote-b".into(),
        "lease-2".into(),
        43,
        "relay".into(),
    );

    let revoked_boot = state.apply_peer_revoked("office studio");
    assert_eq!(revoked_boot.as_deref(), Some("boot-remote-a"));
    assert_eq!(state.paired_peer_count(), 1);
    assert_eq!(state.peers.len(), 1);
    assert_eq!(state.peers[0].peer_id, "peer-b");
    assert!(!state.is_peer_connected("peer-a"));
    assert!(state.attachment_for_peer("peer-a").is_none());
    assert!(state.attachment_for_peer("peer-b").is_some());

    // Unconfirmed live-host revocation surfaces warning visibly rather than claiming clean success.
    let (boot_b, toast_b, confirmed_ok) = state.apply_peer_revoked_report(
        "peer-b",
        "Travel Air",
        &RemoteRevokeReport {
            live_revocation: None,
            live_host_warning: Some("no running Alan host socket".into()),
        },
    );
    assert_eq!(boot_b.as_deref(), Some("boot-remote-b"));
    assert!(
        !confirmed_ok,
        "unconfirmed live revocation must not return ok=true"
    );
    assert!(
        toast_b.contains("could not confirm immediate live session/process termination")
            && toast_b.contains("no running Alan host socket"),
        "unexpected warning toast: {toast_b}"
    );
    assert_eq!(state.last_error.as_deref(), Some(toast_b.as_str()));
    assert!(state.peers.is_empty());

    // Confirmed live-host revocation clears last_error and reports lease/process counts.
    let (_, toast_live, live_ok) = state.apply_peer_revoked_report(
        "peer-c",
        "Lab Mac",
        &RemoteRevokeReport {
            live_revocation: Some(LiveRevocationCounts {
                revoked_leases: vec!["lease-9".into()],
                terminated_pids: vec![42, 43],
            }),
            live_host_warning: None,
        },
    );
    assert!(live_ok);
    assert!(state.last_error.is_none());
    assert!(toast_live.contains("1 lease(s)") && toast_live.contains("2 process(es)"));
}

#[test]
fn remote_proxy_parsers_and_offline_reconnecting_lease_lifecycle_stay_truthful() {
    let ready_line = r#"{"type":"remote_ready","peer_id":"peer-studio","device_label":"Mac Studio","lease_id":"lease-7","entry_pid":19,"transport_path":"relay","boot_id":"b00d0000-0000-4000-8000-000000000009","pid":9001,"runtime_dir":"/tmp/alanr-abc123","socket":"/tmp/alanr-abc123/namespace.ap.sock"}"#;
    let parsed = parse_proxy_ready_line(ready_line).expect("parse remote_ready");
    assert_eq!(parsed.peer_id, "peer-studio");
    assert_eq!(parsed.device_label, "Mac Studio");
    assert_eq!(parsed.lease_id, "lease-7");
    assert_eq!(parsed.entry_pid, 19);
    assert_eq!(parsed.transport_path, "relay");
    assert_eq!(parsed.candidate.status.owner_kind, "remote_proxy");
    assert_eq!(
        parsed.candidate.status.boot_id,
        "b00d0000-0000-4000-8000-000000000009"
    );

    let err_line = r#"{"type":"remote_error","offline":true,"peer":"Mac Studio","reason":"connection timed out after 15s"}"#;
    assert_eq!(
        parse_proxy_error_line(err_line),
        Some((true, "connection timed out after 15s".to_string()))
    );
    assert_eq!(parse_proxy_error_line("not json"), None);

    let mut state = RemoteState::default();
    state.begin_attach("peer-studio", "Mac Studio", None);
    assert_eq!(
        state.attachment_for_peer("peer-studio").unwrap().phase,
        RemoteAttachPhase::Connecting
    );

    state.apply_attach_ready(
        "peer-studio",
        "Mac Studio",
        parsed.candidate.status.boot_id.clone(),
        "lease-7".into(),
        19,
        "relay".into(),
    );
    assert_eq!(
        state
            .attachment_for_peer("peer-studio")
            .unwrap()
            .status_label(),
        "Attached"
    );

    // Network loss marks the attachment truthfully offline while retaining boot_id and lease_id.
    assert!(state.apply_boot_lost(
        &parsed.candidate.status.boot_id,
        "remote host is sleeping or unreachable".into(),
    ));
    let offline = state.attachment_for_peer("peer-studio").unwrap();
    assert_eq!(offline.status_label(), "Offline");
    assert_eq!(offline.lease_id(), Some("lease-7"));
    assert_eq!(
        offline.boot_id(),
        Some(parsed.candidate.status.boot_id.as_str())
    );

    // Reconnecting reuses the saved lease_id rather than inventing an online state.
    state.begin_attach("peer-studio", "Mac Studio", Some("lease-7".into()));
    assert_eq!(
        state.attachment_for_peer("peer-studio").unwrap().phase,
        RemoteAttachPhase::Reconnecting {
            boot_id: Some(parsed.candidate.status.boot_id.clone()),
            lease_id: "lease-7".into(),
        }
    );

    // Failed reconnect returns cleanly to Offline while preserving the lease_id for retry.
    state.apply_attach_offline(
        "peer-studio",
        "Mac Studio",
        "still unreachable over relay".into(),
    );
    assert_eq!(
        state.attachment_for_peer("peer-studio").unwrap().phase,
        RemoteAttachPhase::Offline {
            boot_id: Some(parsed.candidate.status.boot_id),
            lease_id: Some("lease-7".into()),
            reason: "still unreachable over relay".into(),
        }
    );
}

#[test]
fn headless_settings_remote_controls_and_store_update_lost_stay_in_sync() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install_agent_bridge(store);
        (view(), store)
    });

    harness.with_agent(move |_| {
        assert_eq!(SettingsTab::from_wire("remote"), Some(SettingsTab::Remote));
        assert!(
            SettingsTab::agent_items()
                .iter()
                .any(|item| item.value == "remote" && item.label == "Remote")
        );

        // Reveal Settings and select Remote tab; next harness turn flushes revealed scope.
        store.settings_open.set(true);
        store.settings_tab.set(SettingsTab::Remote);
    });

    harness.with_agent(move |registry| {
        // Render Settings → Remote view headlessly to exercise reactive bindings & type scale.
        let _remote_view = crate::settings::render_page(store);

        let snap_for = |id: &str| {
            registry
                .snapshot(&AgentSnapshotOptions {
                    include_off_page: Some(true),
                    limit: Some(0),
                    ..Default::default()
                })
                .into_iter()
                .find(|c| c.r#ref == id || c.state.get("id").and_then(Value::as_str) == Some(id))
                .expect("control registered")
                .state
        };

        // Initially disabled; generating a pairing token fails closed.
        let peers_initial = snap_for(ids::SETTINGS_REMOTE_PEERS);
        assert_eq!(
            peers_initial.get("reachability_enabled"),
            Some(&json!(false))
        );
        assert_eq!(
            peers_initial.get("sleep_assertion"),
            Some(&json!("disabled"))
        );
        assert_eq!(peers_initial.get("paired_peer_count"), Some(&json!(0)));

        let pair_initial = snap_for(ids::SETTINGS_REMOTE_PAIR_TOKEN);
        assert_eq!(pair_initial.get("has_token"), Some(&json!(false)));
        let pair_ref = registry
            .snapshot(&AgentSnapshotOptions {
                include_off_page: Some(true),
                limit: Some(0),
                ..Default::default()
            })
            .into_iter()
            .find(|c| {
                c.state.get("id").and_then(Value::as_str) == Some(ids::SETTINGS_REMOTE_PAIR_TOKEN)
            })
            .expect("pair control")
            .r#ref;
        let gen_res = registry.act(&[AgentStep::new(&pair_ref, "generate")], None);
        assert!(
            !gen_res[0].ok,
            "pairing token generation must fail closed while Remote Reachability is disabled"
        );

        // Enable Remote Reachability, display QR token, and attach a remote peer.
        store.remote.update(|r| {
            r.apply_status_and_peers(
                RemoteStatusReport {
                    host_running: true,
                    enabled: true,
                    node_id: Some("host-node-9999".into()),
                    sleep_assertion: SleepGuardState::Active,
                    connected_peers: Vec::new(),
                    active_lease_count: 0,
                    paired_peer_count: 1,
                },
                RemotePeersReport {
                    node_id: Some("host-node-9999".into()),
                    peers: vec![sample_peer("peer-studio", "Office Mac", "standard")],
                },
            );
            r.apply_pairing_token(sample_token());
            r.apply_attach_ready(
                "peer-studio",
                "Office Mac",
                "remote-boot-1".into(),
                "lease-9".into(),
                15,
                "direct".into(),
            );
        });

        let pair_after = snap_for(ids::SETTINGS_REMOTE_PAIR_TOKEN);
        assert_eq!(pair_after.get("has_token"), Some(&json!(true)));
        assert_eq!(pair_after.get("qr_size"), Some(&json!(29)));
        assert_eq!(pair_after.get("ttl_secs"), Some(&json!(300)));
        assert!(
            !json!(&pair_after).to_string().contains("alan-pair-v1:"),
            "pairing token secret must not leak through agent bridge state"
        );

        // Secret join-token input redacts value in the agent snapshot.
        store
            .remote
            .update(|r| r.join_token_draft = sample_token().token);
        let join_comp = registry
            .snapshot(&AgentSnapshotOptions {
                include_off_page: Some(true),
                limit: Some(0),
                ..Default::default()
            })
            .into_iter()
            .find(|c| c.label.as_deref() == Some("Remote Pairing Token Input"))
            .expect("join token input registered");
        assert_eq!(join_comp.state.get("value"), Some(&json!(REDACTED)));
        assert!(
            !json!(&join_comp.state)
                .to_string()
                .contains("alan-pair-v1:"),
            "secret join token draft must be redacted from agent bridge snapshot"
        );

        let peers_attached = snap_for(ids::SETTINGS_REMOTE_PEERS);
        assert_eq!(
            peers_attached.get("reachability_enabled"),
            Some(&json!(true))
        );
        assert_eq!(
            peers_attached.get("sleep_assertion"),
            Some(&json!("active"))
        );
        assert_eq!(peers_attached.get("paired_peer_count"), Some(&json!(1)));
        assert_eq!(
            peers_attached["attachments"][0]["status"],
            json!("Attached")
        );
        assert_eq!(
            peers_attached["attachments"][0]["lease_id"],
            json!("lease-9")
        );

        // Worker Update::Lost transitions both Instance.link and RemoteState attachment to Offline.
        let mut remote_inst = crate::agent_bridge::tests::mock_live_instance(
            "remote-boot-1",
            "/agent/15",
            "/agent/15",
        );
        remote_inst.project_name = Some("Office Mac (remote)".into());
        store.instances.set(vec![remote_inst]);
        store.apply_batch(vec![Update::Lost {
            key: "remote-boot-1".into(),
            reason: "Iroh QUIC connection closed: idle timeout".into(),
        }]);

        let peers_offline = snap_for(ids::SETTINGS_REMOTE_PEERS);
        assert_eq!(peers_offline["attachments"][0]["status"], json!("Offline"));
        assert_eq!(
            peers_offline["attachments"][0]["lease_id"],
            json!("lease-9")
        );
        assert!(
            store
                .instances
                .with_untracked(|list| { matches!(list[0].link, Link::Lost(_)) })
        );

        // Clear pairing token via semantic control action.
        let clear_res = registry.act(&[AgentStep::new(&pair_ref, "clear")], None);
        assert!(clear_res[0].ok);
        assert_eq!(
            snap_for(ids::SETTINGS_REMOTE_PAIR_TOKEN).get("has_token"),
            Some(&json!(false))
        );
    });
}

#[test]
fn stderr_drain_bounds_pre_ready_tail_and_never_stalls_on_large_output() {
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    // Simulate >128 KiB of diagnostic stderr (well beyond the macOS 16–64 KiB pipe buffer).
    let (reader, mut writer) = std::io::pipe().expect("create os pipe");
    let capture = Arc::new(AtomicBool::new(true));
    let (tail, handle) = proxy::spawn_stderr_drain(reader, Arc::clone(&capture));

    // Write 80 KiB while capturing pre-ready diagnostics, then flip capture off and write 80 KiB more.
    let pre_chunk = vec![b'A'; 1024];
    for _ in 0..79 {
        writer.write_all(&pre_chunk).expect("write pre stderr");
    }
    writer.write_all(b"TAIL_MARKER_123").expect("write marker");
    writer.flush().expect("flush");

    // Wait briefly for reader thread to absorb the marker before flipping capture off.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let saw_marker = tail.lock().unwrap().ends_with(b"TAIL_MARKER_123");
        if saw_marker || std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    capture.store(false, Ordering::Relaxed);

    let post_chunk = vec![b'B'; 1024];
    for _ in 0..80 {
        writer
            .write_all(&post_chunk)
            .expect("post-ready stderr must keep draining without blocking or SIGPIPE");
    }
    drop(writer);
    handle
        .expect("stderr thread spawned")
        .join()
        .expect("join stderr thread");

    let captured = tail.lock().unwrap();
    assert!(
        captured.len() <= proxy::MAX_STDERR_TAIL_BYTES,
        "stderr tail must stay bounded at <= {} bytes, got {}",
        proxy::MAX_STDERR_TAIL_BYTES,
        captured.len()
    );
    assert!(
        captured.ends_with(b"TAIL_MARKER_123"),
        "expected retained pre-ready tail to preserve final diagnostic marker"
    );
}

#[test]
fn non_offline_attach_errors_and_concurrent_reachability_toggles_behave_truthfully() {
    // A log line merely mentioning "remote_ready" must not parse as a ready event.
    assert!(parse_proxy_ready_line(r#"{"type":"log","msg":"remote_ready"}"#).is_err());

    // Non-offline attach failure (e.g. peer revoked) must NOT claim the host is offline.
    let mut state = RemoteState::default();
    state.begin_attach("peer-studio", "Mac Studio", None);
    let toast = state.apply_attach_failure(
        "peer-studio",
        "Mac Studio",
        false,
        "peer was revoked by remote host".into(),
    );
    assert!(
        !toast.to_lowercase().contains("offline"),
        "non-offline failure must not claim offline: {toast}"
    );
    assert_eq!(
        state.last_error.as_deref(),
        Some("peer was revoked by remote host")
    );
    assert!(
        state.attachment_for_peer("peer-studio").is_none(),
        "transient Connecting entry should clear on non-offline auth rejection"
    );

    // Offline failure preserves Offline phase and truthful offline message.
    state.begin_attach("peer-studio", "Mac Studio", None);
    let offline_toast = state.apply_attach_failure(
        "peer-studio",
        "Mac Studio",
        true,
        "connection timed out after 20s".into(),
    );
    assert!(offline_toast.contains("is offline"));
    assert_eq!(
        state
            .attachment_for_peer("peer-studio")
            .unwrap()
            .status_label(),
        "Offline"
    );

    // Concurrent Reachability toggles serialize cleanly and discard stale refreshes.
    let initial_epoch = state.status_epoch;
    assert!(state.begin_reachability_toggle());
    assert!(
        !state.begin_reachability_toggle(),
        "overlapping Reachability toggle must be rejected while in flight"
    );
    let applied_stale = state.apply_refresh_if_current(
        initial_epoch,
        RemoteStatusReport {
            host_running: true,
            enabled: true,
            ..Default::default()
        },
        RemotePeersReport::default(),
    );
    assert!(
        !applied_stale,
        "stale refresh from prior epoch must not overwrite in-flight toggle"
    );
    assert!(!state.status.enabled);
    state.finish_reachability_toggle();
    assert!(
        state.begin_reachability_toggle(),
        "toggle is re-enabled cleanly once prior toggle finishes"
    );
}

#[test]
fn in_flight_counter_keeps_remote_busy_across_overlapping_ops() {
    let mut state = RemoteState::default();
    assert!(!state.is_busy());

    state.begin_op(); // e.g. refresh_remote
    state.begin_op(); // e.g. generate_remote_pairing_token
    assert!(state.is_busy());
    assert_eq!(state.in_flight, 2);

    // First op finishing must NOT clear busy while second op is still running.
    state.finish_op();
    assert!(state.is_busy());
    assert_eq!(state.in_flight, 1);

    // Overlapping reachability toggle increments in_flight too.
    assert!(state.begin_reachability_toggle());
    assert_eq!(state.in_flight, 2);
    state.finish_op();
    assert!(state.is_busy());
    assert!(state.reachability_toggling);

    state.finish_reachability_toggle();
    assert!(!state.is_busy());
    assert_eq!(state.in_flight, 0);
}

#[test]
fn remote_cli_arg_builders_block_dash_flag_injection_and_drop_reaps_proxy() {
    assert_eq!(
        proxy::build_proxy_args("-weird-peer", Some("-lease-id")),
        vec!["remote", "proxy", "--lease=-lease-id", "--", "-weird-peer"]
    );
    assert_eq!(
        proxy::build_join_peer_args("-token-val", Some("--evil-flag"), true),
        vec![
            "remote",
            "pair",
            "--join=-token-val",
            "--json",
            "--companion",
            "--label=--evil-flag",
        ]
    );
    assert_eq!(
        proxy::build_revoke_peer_args("-peer-id"),
        vec!["remote", "revoke", "--json", "--", "-peer-id"]
    );

    #[cfg(unix)]
    {
        let child = std::process::Command::new("/bin/sh")
            .args(["-c", "exec sleep 60"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("spawn proxy fixture");
        let pid = child.id();
        let ready = parse_proxy_ready_line(
            r#"{"type":"remote_ready","peer_id":"peer-drop","device_label":"Drop Mac","lease_id":"lease-d","entry_pid":1,"transport_path":"direct","boot_id":"b00d0000-0000-4000-8000-000000000010","pid":9002,"runtime_dir":"/tmp/alanr-drop","socket":"/tmp/alanr-drop/namespace.ap.sock"}"#,
        )
        .expect("ready");
        let proxy = RemoteProxy::from_test_child(ready, child);
        drop(proxy);
        let raw = i32::try_from(pid).expect("pid fits i32");
        // SAFETY: signal 0 checks whether the dropped child process was killed & reaped.
        let rc = unsafe { libc::kill(raw, 0) };
        assert_ne!(rc, 0, "RemoteProxy::drop must kill and reap child");
    }
}

#[test]
fn toggle_remote_reachability_refuses_host_native_spawn_under_local_vm_placement() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.workstation.update(|w| {
            w.placement = crate::workstation::WorkstationPlacement::LocalVm;
        });
        store.toggle_remote_reachability(true);
        assert!(
            !store
                .remote
                .with_untracked(|r| r.is_busy() || r.reachability_toggling),
            "LocalVm placement must fail closed before spawning Host-Native"
        );
        assert!(store.remote.with_untracked(|r| {
            r.last_error
                .as_deref()
                .is_some_and(|e| e.contains("Local VM Workstation"))
        }));
    });
}

#[test]
fn pairing_role_selection_wires_explicit_cli_args_clears_stale_qr_and_validates_bridge_roles() {
    assert_eq!(
        proxy::build_issue_pairing_token_args(PairingRole::Standard),
        vec!["remote", "pair", "--role", "standard", "--json"]
    );
    assert_eq!(
        proxy::build_issue_pairing_token_args(PairingRole::OwnerMobile),
        vec!["remote", "pair", "--role", "owner-mobile", "--json"]
    );
    assert_eq!(
        proxy::build_issue_pairing_token_args(PairingRole::OwnerCompanion),
        vec!["remote", "pair", "--role", "owner-companion", "--json"]
    );

    let companion_token: PairingTokenDto = serde_json::from_str(
        r#"{"token":"alan-pair-v1:abc:def","role":"owner_companion","host_node_id":"abc","ttl_secs":300,"qr_size":21,"qr_svg_path":"M0 0"}"#,
    )
    .expect("deserialize companion token");
    assert_eq!(
        companion_token.cli_join_command(),
        "alan remote pair --join \"alan-pair-v1:abc:def\" --companion"
    );
    assert!(!companion_token.is_owner_mobile());

    let mobile_token: PairingTokenDto = serde_json::from_str(
        r#"{"token":"alan-pair-v1:abc:def","role":"owner_mobile","host_node_id":"abc","ttl_secs":300,"qr_size":21,"qr_svg_path":"M0 0"}"#,
    )
    .expect("deserialize mobile token");
    assert!(mobile_token.is_owner_mobile());

    // Switching role clears any previously displayed QR issued for a different role.
    let mut state = RemoteState::default();
    assert_eq!(state.pair_role, PairingRole::Standard);
    state.apply_pairing_token(sample_token());
    assert!(state.pairing.is_some());
    state.set_pair_role(PairingRole::Standard);
    assert!(state.pairing.is_some(), "same role keeps existing QR");
    state.set_pair_role(PairingRole::OwnerMobile);
    assert_eq!(state.pair_role, PairingRole::OwnerMobile);
    assert!(state.pairing.is_none(), "different role clears stale QR");

    // Agent bridge exposes selected_role / token_role and rejects unknown roles fail-closed.
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install_agent_bridge(store);
        (view(), store)
    });
    harness.with_agent(move |_| {
        store.settings_open.set(true);
        store.settings_tab.set(SettingsTab::Remote);
    });
    harness.with_agent(move |registry| {
        let _remote_view = crate::settings::render_page(store);
        let pair_comp = || {
            registry
                .snapshot(&AgentSnapshotOptions {
                    include_off_page: Some(true),
                    limit: Some(0),
                    ..Default::default()
                })
                .into_iter()
                .find(|c| {
                    c.state.get("id").and_then(Value::as_str)
                        == Some(ids::SETTINGS_REMOTE_PAIR_TOKEN)
                })
                .expect("pair token control")
        };

        let initial = pair_comp();
        let pair_ref = initial.r#ref.clone();
        assert_eq!(initial.state.get("selected_role"), Some(&json!("standard")));

        let ok = registry.act(
            &[AgentStep::new(&pair_ref, "set_role").with_args(vec![json!("owner_mobile")])],
            None,
        );
        assert!(ok[0].ok, "set_role owner_mobile should succeed: {ok:?}");
        assert_eq!(
            pair_comp().state.get("selected_role"),
            Some(&json!("owner_mobile"))
        );

        let bad = registry.act(
            &[AgentStep::new(&pair_ref, "set_role").with_args(vec![json!("superadmin")])],
            None,
        );
        assert!(!bad[0].ok, "unknown role must fail closed");
        assert_eq!(
            pair_comp().state.get("selected_role"),
            Some(&json!("owner_mobile"))
        );

        store.remote.update(|r| {
            r.status.enabled = true;
            r.apply_pairing_token(mobile_token.clone());
        });
        assert_eq!(
            pair_comp().state.get("token_role"),
            Some(&json!("owner_mobile"))
        );
        let bad_gen = registry.act(
            &[AgentStep::new(&pair_ref, "generate").with_args(vec![json!("unknown_role")])],
            None,
        );
        assert!(
            !bad_gen[0].ok,
            "generate with unknown role must fail closed"
        );
    });
}
