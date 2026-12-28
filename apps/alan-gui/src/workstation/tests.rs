//! Headless behavior tests for Local Persistent VM Workstation switcher & VM controls
//! (`ADR-0073` Phase B, Task 3.1).
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "unit tests fail fast on unexpected state"
)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, bail};
use nsh_core::prelude::view;
use nsh_ui_sdk::AgentChoice;
use nsh_ui_sdk::nsh_ui_agent::{AgentSnapshotOptions, AgentStep};
use serde_json::{Value, json};

use super::cli::{
    WorkstationCancelToken, WorkstationCliRequest, WorkstationCliRunner, parse_snapshot_json,
    parse_status_json,
};
use super::*;
use crate::agent_bridge::{ids, install_agent_bridge};
use crate::state::{SettingsTab, Store};

fn sample_status(
    available: bool,
    running: bool,
    snapshots: Vec<WorkstationSnapshotRecord>,
) -> WorkstationStatusReport {
    WorkstationStatusReport {
        name: "default".into(),
        placement: WorkstationPlacement::LocalVm,
        backend: if available {
            VmBackendKind::AppleContainer
        } else {
            VmBackendKind::Unavailable
        },
        backend_available: available,
        backend_detail: if available {
            "apple/container ready".into()
        } else {
            "apple/container CLI not installed on this host".into()
        },
        state: if running {
            WorkstationLifecycleState::Running
        } else {
            WorkstationLifecycleState::Stopped
        },
        provisioned: true,
        vm_id: "alan-ws-default".into(),
        boot_id: running.then(|| "boot-vm-001".into()),
        host_pid: running.then_some(4242),
        endpoint_dir: running.then(|| PathBuf::from("/tmp/alan-vm-ep")),
        socket: running.then(|| PathBuf::from("/tmp/alan-vm-ep/namespace.ap.sock")),
        disk_dir: PathBuf::from("/tmp/System Store/workstations/default/disk"),
        disk_image_logical_bytes: 20 * 1024 * 1024 * 1024,
        disk_image_allocated_bytes: 512 * 1024 * 1024,
        personal_data_bytes: 4 * 1024 * 1024,
        personal_file_count: 17,
        host_projection_enabled: true,
        host_projection_mount: Some("/mnt/workstation".into()),
        disk_notice: None,
        last_snapshot: snapshots.last().map(|s| s.id.clone()),
        snapshots,
    }
}

fn sample_snapshot(id: &str) -> WorkstationSnapshotRecord {
    WorkstationSnapshotRecord {
        id: id.into(),
        created_at_ms: 1_735_000_000_000,
        backing: DiskCloneBacking::ApfsClonefile,
        disk_image_logical_bytes: 20 * 1024 * 1024 * 1024,
        disk_image_allocated_bytes: 512 * 1024 * 1024,
        personal_data_bytes: 4 * 1024 * 1024,
        personal_file_count: 17,
        note: Some("baseline".into()),
    }
}

struct MockCliRunner {
    calls: Arc<Mutex<Vec<Vec<String>>>>,
    state: Arc<Mutex<WorkstationStatusReport>>,
    delay: Duration,
}

impl MockCliRunner {
    fn new(initial: WorkstationStatusReport) -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            state: Arc::new(Mutex::new(initial)),
            delay: Duration::ZERO,
        }
    }
}

impl WorkstationCliRunner for MockCliRunner {
    fn run(&self, args: &[String], cancel: &WorkstationCancelToken) -> Result<String> {
        if !self.delay.is_zero() {
            let start = std::time::Instant::now();
            while start.elapsed() < self.delay {
                if cancel.is_cancelled() {
                    bail!("workstation operation cancelled");
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if cancel.is_cancelled() {
            bail!("workstation operation cancelled");
        }
        self.calls.lock().unwrap().push(args.to_vec());
        let sub = args.get(1).map(String::as_str).unwrap_or("");
        let mut st = self.state.lock().unwrap();
        match sub {
            "status" => Ok(serde_json::to_string(&*st)?),
            "boot" => {
                if !st.backend_available {
                    bail!("cannot boot Local VM Workstation: {}", st.backend_detail);
                }
                st.state = WorkstationLifecycleState::Running;
                st.host_pid = Some(9999);
                st.boot_id = Some("boot-vm-live".into());
                Ok(serde_json::to_string(&*st)?)
            }
            "stop" => {
                st.state = WorkstationLifecycleState::Stopped;
                st.host_pid = None;
                st.boot_id = None;
                Ok(serde_json::to_string(&*st)?)
            }
            "snapshot" => {
                let id = args
                    .iter()
                    .position(|a| a == "--")
                    .and_then(|i| args.get(i + 1))
                    .cloned()
                    .unwrap_or_else(|| "snap".into());
                let rec = sample_snapshot(&id);
                st.snapshots.retain(|s| s.id != id);
                st.snapshots.push(rec.clone());
                st.last_snapshot = Some(id);
                Ok(serde_json::to_string(&rec)?)
            }
            "rollback" => {
                let id = args
                    .iter()
                    .position(|a| a == "--")
                    .and_then(|i| args.get(i + 1))
                    .cloned()
                    .unwrap_or_default();
                if !st.snapshots.iter().any(|s| s.id == id) {
                    bail!("snapshot `{id}` not found");
                }
                st.last_snapshot = Some(id);
                Ok(serde_json::to_string(&*st)?)
            }
            "reset" => {
                let purge = args.iter().any(|a| a == "--purge-snapshots");
                if purge {
                    st.snapshots.clear();
                    st.last_snapshot = None;
                }
                st.personal_file_count = 0;
                st.personal_data_bytes = 0;
                Ok(serde_json::to_string(&*st)?)
            }
            other => bail!("unexpected subcommand `{other}`"),
        }
    }
}

#[test]
fn placement_switching_fails_closed_when_vm_substrate_unavailable_and_never_downgrades() {
    let mut st = WorkstationState::default();
    assert_eq!(st.placement, WorkstationPlacement::LocalHostNative);
    assert!(!st.is_fail_closed_blocked());

    // Probe reports unavailable Local VM substrate.
    let req_id = st.begin_operation(WorkstationOperation::RefreshStatus);
    assert!(st.apply_status_response(
        req_id,
        WorkstationOperation::RefreshStatus,
        Ok(sample_status(false, false, vec![])),
    ));
    assert!(st.is_substrate_unavailable());
    assert!(!st.is_fail_closed_blocked());

    // Selecting Local VM MUST fail closed with actionable guidance and NEVER silently downgrade.
    let outcome = st.select_placement(WorkstationPlacement::LocalVm);
    assert!(
        matches!(outcome, PlacementSelectionOutcome::FailClosedUnavailable(ref msg) if msg.contains("not silently downgrade")),
        "expected fail-closed unavailable outcome, got {outcome:?}"
    );
    assert_eq!(
        st.placement,
        WorkstationPlacement::LocalVm,
        "must preserve LocalVm selection rather than silently downgrading to Host-Native"
    );
    assert!(st.is_fail_closed_blocked());
    assert!(st.validate_boot().is_err());

    // Explicit user switch back to Local Host-Native clears the fail-closed block.
    let back = st.select_placement(WorkstationPlacement::LocalHostNative);
    assert_eq!(
        back,
        PlacementSelectionOutcome::Selected(WorkstationPlacement::LocalHostNative)
    );
    assert!(!st.is_fail_closed_blocked());
    assert!(st.last_error.is_none());
}

#[test]
fn cli_request_args_and_json_parsing_match_alan_workstation_contract() {
    assert_eq!(
        WorkstationCliRequest::Status {
            name: "default".into()
        }
        .build_args(),
        vec!["workstation", "status", "--name", "default", "--json"]
    );
    assert_eq!(
        WorkstationCliRequest::Boot {
            name: "dev".into(),
            disk_size_gib: 32,
            cpus: 4,
            memory_mib: 4096,
            host_root: Some(PathBuf::from("/Users/alice/code")),
            network: true,
        }
        .build_args(),
        vec![
            "workstation",
            "boot",
            "--name",
            "dev",
            "--disk-size-gib",
            "32",
            "--cpus",
            "4",
            "--memory-mib",
            "4096",
            "--host-root=/Users/alice/code",
            "--network",
            "--json"
        ]
    );
    assert_eq!(
        WorkstationCliRequest::Snapshot {
            name: "dev".into(),
            snapshot_id: "clean-v1".into(),
            note: Some("pre-upgrade".into()),
        }
        .build_args(),
        vec![
            "workstation",
            "snapshot",
            "--name",
            "dev",
            "--note=pre-upgrade",
            "--json",
            "--",
            "clean-v1",
        ]
    );
    assert_eq!(
        WorkstationCliRequest::Rollback {
            name: "dev".into(),
            snapshot_id: "clean-v1".into(),
        }
        .build_args(),
        vec![
            "workstation",
            "rollback",
            "--name",
            "dev",
            "--json",
            "--",
            "clean-v1",
        ]
    );
    assert_eq!(
        WorkstationCliRequest::Reset {
            name: "dev".into(),
            purge_snapshots: true,
            disk_size_gib: Some(20),
        }
        .build_args(),
        vec![
            "workstation",
            "reset",
            "--name",
            "dev",
            "--purge-snapshots",
            "--disk-size-gib",
            "20",
            "--json"
        ]
    );

    let status = sample_status(true, true, vec![sample_snapshot("clean-v1")]);
    let json = serde_json::to_string(&status).unwrap();
    assert_eq!(parse_status_json(&json).unwrap(), status);

    let snap = sample_snapshot("snap-2");
    let snap_json = serde_json::to_string(&snap).unwrap();
    assert_eq!(parse_snapshot_json(&snap_json).unwrap(), snap);

    assert!(validate_identifier("snapshot ID", "clean-v1_a").is_ok());
    assert!(validate_identifier("snapshot ID", "../escape").is_err());
    assert!(validate_identifier("snapshot ID", "has space").is_err());
    assert!(validate_identifier("snapshot ID", "").is_err());
}

#[test]
fn stale_response_rejection_and_cancellation_prevent_out_of_order_corruption() {
    let mut st = WorkstationState::default();
    let req1 = st.begin_operation(WorkstationOperation::RefreshStatus);
    let req2 = st.begin_operation(WorkstationOperation::Boot);
    assert_ne!(req1, req2);

    // Late completion of req1 must be rejected and leave req2 in-flight.
    assert!(!st.apply_status_response(
        req1,
        WorkstationOperation::RefreshStatus,
        Ok(sample_status(false, false, vec![])),
    ));
    assert!(st.status.is_none());
    assert_eq!(st.in_flight.map(|f| f.request_id), Some(req2));

    // Current req2 completion applies cleanly.
    assert!(st.apply_status_response(
        req2,
        WorkstationOperation::Boot,
        Ok(sample_status(true, true, vec![])),
    ));
    assert!(st.is_vm_running());
    assert!(!st.is_busy());

    // Cancelling req3 invalidates its request_id so its late error/success is ignored.
    let req3 = st.begin_operation(WorkstationOperation::Stop);
    assert!(st.cancel_in_flight());
    assert!(!st.is_busy());
    assert!(!st.apply_status_response(
        req3,
        WorkstationOperation::Stop,
        Err("late timeout".into()),
    ));
    assert!(st.last_error.is_none());
    assert!(st.is_vm_running());
}

#[test]
fn mock_cli_store_lifecycle_and_destructive_confirmation_gating() {
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let _guard = rt.enter();
    let runner = Arc::new(MockCliRunner::new(sample_status(true, false, vec![])));
    let calls = Arc::clone(&runner.calls);
    let runner_for_mount = Arc::clone(&runner);

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        let _reg = install_agent_bridge(store);
        store.set_workstation_cli_runner(runner_for_mount);
        (view(), store)
    });

    let wait_until_idle = |harness: &mut nsh_ui_sdk::AgentCoreHarness| {
        for _ in 0..80 {
            harness.flush_tasks();
            let busy =
                harness.with_agent(move |_| store.workstation.with_untracked(|w| w.is_busy()));
            if !busy {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("workstation operation stayed busy");
    };

    // 1. Refresh status populates available stopped VM.
    harness.with_agent(move |_| store.refresh_workstation_status());
    wait_until_idle(&mut harness);
    harness.with_agent(move |_| {
        assert!(store.workstation.with_untracked(|w| w.status.is_some()));
        assert!(!store.workstation.with_untracked(|w| w.is_vm_running()));
    });

    // 2. Boot VM -> Running.
    harness.with_agent(move |_| store.boot_workstation_vm());
    wait_until_idle(&mut harness);
    harness.with_agent(move |_| {
        assert!(store.workstation.with_untracked(|w| w.is_vm_running()));
    });

    // 3. Offline snapshot while running fails closed without spawning CLI.
    let calls_before_bad_snap = calls.lock().unwrap().len();
    harness.with_agent(move |_| {
        store.create_workstation_snapshot("bad-online".into(), None);
        assert!(
            store.workstation.with_untracked(|w| w
                .last_error
                .as_deref()
                .unwrap_or("")
                .contains("Stop"))
        );
    });
    assert_eq!(calls.lock().unwrap().len(), calls_before_bad_snap);

    // 4. Stop VM -> Stopped.
    harness.with_agent(move |_| store.stop_workstation_vm());
    wait_until_idle(&mut harness);
    harness.with_agent(move |_| {
        assert!(!store.workstation.with_untracked(|w| w.is_vm_running()));
    });

    // 5. Create offline snapshot -> recorded in status.
    harness.with_agent(move |_| {
        store.create_workstation_snapshot("clean-v1".into(), Some("baseline".into()));
    });
    wait_until_idle(&mut harness);
    harness.with_agent(move |_| {
        assert_eq!(
            store
                .workstation
                .with_untracked(|w| w.status.as_ref().unwrap().snapshots.len()),
            1
        );
    });

    // 6. Rollback MUST ask for confirmation before running `alan workstation rollback`.
    let calls_before_rollback = calls.lock().unwrap().len();
    harness.with_agent(move |_| {
        store.request_rollback_workstation_snapshot("clean-v1".into());
        assert!(
            store.confirm_action.with_untracked(|c| c.is_some()),
            "rollback must open confirmation modal"
        );
    });
    assert_eq!(
        calls.lock().unwrap().len(),
        calls_before_rollback,
        "rollback CLI must not execute before confirmation"
    );
    harness.with_agent(move |_| store.accept_confirm());
    wait_until_idle(&mut harness);
    assert!(
        calls
            .lock()
            .unwrap()
            .last()
            .is_some_and(|argv| argv.get(1).map(String::as_str) == Some("rollback"))
    );

    // 7. Reset with purge MUST also ask for confirmation before running `alan workstation reset`.
    let calls_before_reset = calls.lock().unwrap().len();
    harness.with_agent(move |_| {
        store.workstation.update(|w| w.reset_purge_snapshots = true);
        store.request_reset_workstation_vm();
        assert!(
            store.confirm_action.with_untracked(|c| c.is_some()),
            "reset must open confirmation modal"
        );
    });
    assert_eq!(calls.lock().unwrap().len(), calls_before_reset);
    harness.with_agent(move |_| store.accept_confirm());
    wait_until_idle(&mut harness);
    harness.with_agent(move |_| {
        assert_eq!(
            store
                .workstation
                .with_untracked(|w| w.status.as_ref().unwrap().snapshots.len()),
            0
        );
    });
}

#[test]
fn settings_workstation_agent_bridge_controls_and_tab_wiring() {
    assert_eq!(
        SettingsTab::from_wire("workstation"),
        Some(SettingsTab::Workstation)
    );
    assert!(
        SettingsTab::agent_items()
            .iter()
            .any(|item| item.value == "workstation")
    );

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        let _reg = install_agent_bridge(store);
        let runner = Arc::new(MockCliRunner::new(sample_status(false, false, vec![])));
        store.set_workstation_cli_runner(runner);
        (view(), store)
    });

    harness.with_agent(move |_| {
        store.settings_open.set(true);
        store.settings_tab.set(SettingsTab::Workstation);
    });

    harness.with_agent(move |registry| {
        let _settings_view = crate::settings::render_page(store);
        let _pill_view = crate::desktop::bar(store);

        let snap_for = |id: &str| {
            registry
                .snapshot(&AgentSnapshotOptions {
                    include_off_page: Some(true),
                    limit: Some(0),
                    ..Default::default()
                })
                .into_iter()
                .find(|c| {
                    c.r#ref == id
                        || crate::agent_bridge::resolve_control_id(registry, &c.r#ref).as_deref()
                            == Some(id)
                        || c.state.get("id").and_then(Value::as_str) == Some(id)
                })
                .unwrap_or_else(|| panic!("expected control `{id}`"))
        };

        let initial = snap_for(ids::SETTINGS_WORKSTATION_STATUS);
        assert_eq!(
            initial.state.get("placement").and_then(Value::as_str),
            Some("local_host_native")
        );

        // Seed unavailable substrate and switch placement via semantic control -> fails closed.
        store.workstation.update(|w| {
            w.status = Some(sample_status(false, false, vec![]));
        });
        let place_ref = snap_for(ids::SETTINGS_WORKSTATION_PLACEMENT).r#ref;
        let res = registry.act(
            &[AgentStep::new(&place_ref, "setValue").with_args(vec![json!("local_vm")])],
            None,
        );
        assert!(res[0].ok);

        let after = snap_for(ids::SETTINGS_WORKSTATION_STATUS);
        assert_eq!(
            after.state.get("placement").and_then(Value::as_str),
            Some("local_vm")
        );
        assert_eq!(
            after
                .state
                .get("fail_closed_blocked")
                .and_then(Value::as_bool),
            Some(true)
        );
    });
}

#[test]
fn open_project_fails_closed_under_local_vm_when_unavailable_or_stopped() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        let _reg = install_agent_bridge(store);
        (view(), store)
    });

    harness.with_agent(move |_| {
        // 1. Unavailable VM substrate -> open_project fails closed, never wakes Host-Native.
        store.workstation.update(|w| {
            w.status = Some(sample_status(false, false, vec![]));
            w.select_placement(WorkstationPlacement::LocalVm);
        });
        store.open_project(
            PathBuf::from("/tmp/alan-proj-fail-closed"),
            crate::host_runner::LaunchMode::Fresh,
            crate::host_runner::Posture::Governed,
        );
        assert!(
            store.waking_projects.with_untracked(|s| s.is_empty()),
            "must not start a Host-Native launch when LocalVm substrate is unavailable"
        );
        assert!(store.workstation.with_untracked(|w| {
            w.last_error
                .as_deref()
                .unwrap_or("")
                .contains("not silently downgrade")
        }));

        // 2. Available substrate but VM stopped -> open_project still fails closed.
        store.workstation.update(|w| {
            w.status = Some(sample_status(true, false, vec![]));
            w.last_error = None;
        });
        store.open_project(
            PathBuf::from("/tmp/alan-proj-stopped-vm"),
            crate::host_runner::LaunchMode::Fresh,
            crate::host_runner::Posture::Governed,
        );
        assert!(
            store.waking_projects.with_untracked(|s| s.is_empty()),
            "must not silently launch Host-Native when LocalVm is stopped"
        );
        assert!(store.workstation.with_untracked(|w| {
            w.last_error
                .as_deref()
                .unwrap_or("")
                .contains("is not running")
        }));
    });
}

#[test]
fn refresh_and_concurrent_mutations_never_kill_in_flight_vm_operation() {
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let _guard = rt.enter();
    let mut runner_inner = MockCliRunner::new(sample_status(true, false, vec![]));
    runner_inner.delay = Duration::from_millis(80);
    let runner = Arc::new(runner_inner);
    let calls = Arc::clone(&runner.calls);
    let runner_for_mount = Arc::clone(&runner);

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        let _reg = install_agent_bridge(store);
        store.set_workstation_cli_runner(runner_for_mount);
        (view(), store)
    });

    // Start a slow Boot operation.
    harness.with_agent(move |_| {
        store.workstation.update(|w| {
            w.status = Some(sample_status(true, false, vec![]));
        });
        store.boot_workstation_vm();
        assert_eq!(
            store.workstation.with_untracked(|w| w.mutating_in_flight()),
            Some(WorkstationOperation::Boot)
        );
        let boot_req_id = store.workstation.with_untracked(|w| w.active_request_id);

        // Navigating to Workstation tab / clicking Refresh must NOT cancel Boot.
        store.refresh_workstation_status();
        assert_eq!(
            store.workstation.with_untracked(|w| w.active_request_id),
            boot_req_id
        );
        assert_eq!(
            store.workstation.with_untracked(|w| w.mutating_in_flight()),
            Some(WorkstationOperation::Boot)
        );

        // A concurrent Stop attempt while Boot is running must be rejected without killing Boot.
        store.stop_workstation_vm();
        assert_eq!(
            store.workstation.with_untracked(|w| w.active_request_id),
            boot_req_id
        );
        assert!(store.workstation.with_untracked(|w| {
            w.last_error
                .as_deref()
                .unwrap_or("")
                .contains("still running")
        }));
    });

    // Boot completes cleanly despite the intervening refresh and rejected concurrent stop.
    for _ in 0..80 {
        harness.flush_tasks();
        if !harness.with_agent(move |_| store.workstation.with_untracked(|w| w.is_busy())) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    harness.with_agent(move |_| {
        assert!(store.workstation.with_untracked(|w| w.is_vm_running()));
    });
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[test]
fn validate_identifier_and_cli_args_block_dash_flag_injection_and_pid_kill_guard() {
    // Leading `-` rejected in workstation & snapshot identifiers.
    assert!(validate_identifier("workstation name", "-evil").is_err());
    assert!(validate_identifier("snapshot ID", "--json").is_err());
    assert!(validate_identifier("snapshot ID", "-").is_err());
    assert!(validate_identifier("snapshot ID", "ok-1_a").is_ok());

    // Arbitrary paths/notes use `--flag=value` and positionals follow `--`.
    let boot_args = WorkstationCliRequest::Boot {
        name: "dev".into(),
        disk_size_gib: 20,
        cpus: 2,
        memory_mib: 2048,
        host_root: Some(PathBuf::from("-weird-dir")),
        network: false,
    }
    .build_args();
    assert!(boot_args.iter().any(|a| a == "--host-root=-weird-dir"));

    let snap_args = WorkstationCliRequest::Snapshot {
        name: "dev".into(),
        snapshot_id: "clean-v1".into(),
        note: Some("--purge-snapshots".into()),
    }
    .build_args();
    assert_eq!(
        snap_args,
        vec![
            "workstation",
            "snapshot",
            "--name",
            "dev",
            "--note=--purge-snapshots",
            "--json",
            "--",
            "clean-v1",
        ]
    );

    // PID guard rejects 0 and values > i32::MAX before libc::kill.
    assert_eq!(super::cli::validated_kill_pid(0), None);
    assert_eq!(super::cli::validated_kill_pid(u32::MAX), None);
    assert_eq!(super::cli::validated_kill_pid(i32::MAX as u32 + 1), None);
    assert_eq!(super::cli::validated_kill_pid(4242), Some(4242));
}

#[test]
fn local_vm_cold_start_bootstrap_refreshes_vm_status_without_attaching_canonical() {
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let _guard = rt.enter();
    let runner = Arc::new(MockCliRunner::new(sample_status(true, true, vec![])));
    let calls = Arc::clone(&runner.calls);
    let runner_for_mount = Arc::clone(&runner);

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        store.set_workstation_cli_runner(runner_for_mount);
        (view(), store)
    });

    harness.with_agent(move |_| {
        store.workstation.update(|w| {
            w.placement = WorkstationPlacement::LocalVm;
        });
        assert!(store.workstation.with_untracked(|w| w.status.is_none()));
        store.start_placement_bootstrap();
    });

    for _ in 0..80 {
        harness.flush_tasks();
        if harness.with_agent(move |_| store.workstation.with_untracked(|w| w.status.is_some())) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    harness.with_agent(move |_| {
        assert!(store.workstation.with_untracked(|w| w.is_vm_running()));
        assert!(
            store.instances.with_untracked(|list| list.is_empty()),
            "LocalVm cold start must not attach a Local Host-Native canonical host"
        );
    });
    assert!(
        calls
            .lock()
            .unwrap()
            .iter()
            .any(|argv| argv.get(1).map(String::as_str) == Some("status"))
    );
}
