//! Seeded Deterministic Simulation Tests (DST) for `Alan.app` (`Store`) state machines.
//!
//! Runs >= 100 deterministic fault schedules (replay any single seed via `ALAN_DST_SEED=<n>`)
//! over `Store` transitions:
//! - `LocalHostNative` vs `LocalVm` placement & fail-closed guards (`attach_canonical_if_live`,
//!   `toggle_remote_reachability`)
//! - `request_quit` -> Keep Running (`cancel_shutdown`) vs `quit_now`
//! - `idle_blockers` & `is_globally_idle` fail-closed checks
//! - `worker::reject_write` for `Intent::Browser` (`RefreshFrame`, `Ctl` takeover release)
//! - Concurrent `remote.in_flight` starts/completions & non-underflow
//! - `UpdateState` `notice` + `last_error` precedence & idle-update deferral
//! - `Companion` tier activation + screen-lock / idle-timeout / Takeover revocation.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "DST harness fails fast with seed/step diagnostics"
)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use nsh_core::prelude::view;

use crate::browser::ap_client::reject_intent;
use crate::browser::{
    BrowserBackendKind, BrowserOp, BrowserStatusDto, BrowserViewportHintDto, StatusTabDto,
    TakeoverReason, TakeoverStatusDto, TakeoverYieldDto,
};
use crate::client::Snapshot;
use crate::companion::{
    CompanionRevocationReason, CompanionTccStatus, CompanionTier, CompanionTransport,
    TccPermissionState,
};
use crate::discovery::{Candidate, HostStatus};
use crate::model::{Activity, PendingRequest, ProcessNode};
use crate::remote::RemoteState;
use crate::state::{Instance, Link, Store};
use crate::update::{
    IDLE_DEBOUNCE, IdleUpdateAction, ReleaseChannel, UpdatePolicy, UpdatePopoverPhase,
    UpdateReport, idle_blockers, is_globally_idle,
};
use crate::worker::{Bridge, Intent, Update};
use crate::workstation::{
    VmBackendKind, WorkstationCancelToken, WorkstationCliRunner, WorkstationLifecycleState,
    WorkstationOperation, WorkstationPlacement, WorkstationStatusReport,
};

const DEFAULT_SEED_COUNT: u64 = 120;
const STEPS_PER_SEED: usize = 36;

/// Zero-dependency deterministic PRNG (SplitMix64) so `apps/alan-gui` stays dependency-light.
struct SplitMix64(u64);

impl SplitMix64 {
    fn seed_from_u64(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9E37_79B9_7F4A_7C15))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range(&mut self, upper: usize) -> usize {
        if upper <= 1 {
            0
        } else {
            (self.next_u64() as usize) % upper
        }
    }

    fn bool_p(&mut self, numerator: u64, denominator: u64) -> bool {
        (self.next_u64() % denominator) < numerator
    }
}

fn selected_seeds() -> Vec<u64> {
    if let Ok(raw) = std::env::var("ALAN_DST_SEED")
        && let Ok(seed) = raw.trim().parse::<u64>()
    {
        return vec![seed];
    }
    (1..=DEFAULT_SEED_COUNT).collect()
}

struct HermeticWorkstationRunner;

impl WorkstationCliRunner for HermeticWorkstationRunner {
    fn run(&self, _args: &[String], _cancel: &WorkstationCancelToken) -> Result<String> {
        anyhow::bail!("hermetic DST runner does not spawn real `alan workstation` CLI")
    }
}

fn sample_vm_status(available: bool, running: bool) -> WorkstationStatusReport {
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
            "VM backend unavailable".into()
        },
        state: if running {
            WorkstationLifecycleState::Running
        } else {
            WorkstationLifecycleState::Stopped
        },
        provisioned: true,
        vm_id: "alan-ws-default".into(),
        boot_id: running.then(|| "boot-vm-dst".into()),
        host_pid: running.then_some(4242),
        endpoint_dir: running.then(|| PathBuf::from("/tmp/alan-dst-vm-ep")),
        socket: running.then(|| PathBuf::from("/tmp/alan-dst-vm-ep/namespace.ap.sock")),
        ..WorkstationStatusReport::default()
    }
}

fn managed_live_instance(boot_id: &str, active_work: bool) -> Instance {
    let mut snap = Snapshot {
        agent: "/agent/7".into(),
        root_agent: "/agent/7".into(),
        activity: if active_work {
            Activity::Running
        } else {
            Activity::Idle
        },
        observed: Some(Instant::now()),
        peers_observed: Some(Instant::now()),
        census_complete: true,
        requests_complete: true,
        processes: vec![ProcessNode {
            pid: 7,
            agent_path: "/agent/7".into(),
            parent_pid: None,
            status: "running".into(),
            title: "Root".into(),
        }],
        browser: Some(BrowserStatusDto {
            backend: BrowserBackendKind::Isolated,
            active_tab_count: 1,
            active_tab_id: Some("tab-1".into()),
            tabs: vec![StatusTabDto {
                id: "tab-1".into(),
                url: "https://example.com/login".into(),
                title: "Sign in".into(),
                backend: BrowserBackendKind::Isolated,
                takeover_active: true,
                sensitive_surface: None,
            }],
            takeover: TakeoverStatusDto {
                active: true,
                pending_yield: Some(TakeoverYieldDto {
                    yield_id: "y-browser-1".into(),
                    kind: crate::browser::BROWSER_TAKEOVER_YIELD_KIND.into(),
                    tab_id: "tab-1".into(),
                    reason: TakeoverReason::Login,
                    url: "https://example.com/login".into(),
                    title: "Sign in".into(),
                    backend: BrowserBackendKind::Isolated,
                    summary: "Login required".into(),
                    viewport_hint: BrowserViewportHintDto {
                        tab_id: "tab-1".into(),
                        backend: BrowserBackendKind::Isolated,
                        target_id: None,
                        window_title: "Alan Browser".into(),
                        credential_isolation: "direct_human_viewport_only".into(),
                    },
                    credential_isolation: "direct_human_viewport_only".into(),
                    requested_at: "2026-01-01T00:00:00Z".into(),
                }),
            },
            ..BrowserStatusDto::default()
        }),
        ..Snapshot::default()
    };
    snap.queue.known = true;
    if active_work {
        snap.requests.push(PendingRequest::from_files(
            "r-dst-1",
            "confirmation",
            "Confirm action",
            "{}",
        ));
    }
    Instance {
        candidate: Candidate {
            runtime_dir: PathBuf::from(format!("/tmp/alan-dst-{boot_id}")),
            status: HostStatus {
                version: 2,
                local_attachment_protocol_version: 4,
                boot_id: boot_id.into(),
                pid: 9001,
                owner_kind: "app".into(),
                readiness: "ready".into(),
                socket: PathBuf::from(format!("/tmp/alan-dst-{boot_id}/namespace.ap.sock")),
            },
        },
        agent: Some("/agent/7".into()),
        focus_epoch: 1,
        link: Link::Live,
        snap,
        live: String::new(),
        output_watermark: 0,
        writes: Vec::new(),
        managed: true,
        ephemeral: false,
        project_name: Some("dst-proj".into()),
        project_dir: Some(PathBuf::from("/tmp/dst-proj")),
        posture: "governed".into(),
    }
}

fn assert_invariants(
    seed: u64,
    step: usize,
    store: Store,
    expected_in_flight: usize,
    expected_toggling: bool,
) {
    // 1. `remote.in_flight` never underflows and matches active ops.
    let (actual_in_flight, actual_toggling, remote_busy, remote_attachments) =
        store.remote.with_untracked(|r| {
            (
                r.in_flight,
                r.reachability_toggling,
                r.is_busy(),
                r.attachments.len(),
            )
        });
    assert_eq!(
        actual_in_flight, expected_in_flight,
        "DST failed on SEED={seed} step={step}: remote.in_flight mismatch"
    );
    assert_eq!(
        actual_toggling, expected_toggling,
        "DST failed on SEED={seed} step={step}: remote.reachability_toggling mismatch"
    );
    assert_eq!(
        remote_busy,
        expected_in_flight > 0 || expected_toggling,
        "DST failed on SEED={seed} step={step}: remote.is_busy() disagrees with in_flight/toggling"
    );

    // 2. `idle_blockers` NEVER reports idle while Companion / VM / Browser / Remote is active.
    let blockers = idle_blockers(store);
    let comp_active = store
        .companion
        .with_untracked(|c| c.tier.is_active() || c.activating);
    let vm_busy = store.workstation.with_untracked(|w| w.is_busy());
    let browser_open = store.browser.with_untracked(|b| b.open);
    if comp_active {
        assert!(
            blockers.iter().any(|b| b.contains("Companion")),
            "DST failed on SEED={seed} step={step}: idle_blockers missed active Companion ({blockers:?})"
        );
        assert!(
            !is_globally_idle(store),
            "DST failed on SEED={seed} step={step}: is_globally_idle true while Companion active"
        );
    }
    if vm_busy {
        assert!(
            blockers.iter().any(|b| b.contains("Workstation VM")),
            "DST failed on SEED={seed} step={step}: idle_blockers missed busy Workstation VM ({blockers:?})"
        );
        assert!(
            !is_globally_idle(store),
            "DST failed on SEED={seed} step={step}: is_globally_idle true while VM op active"
        );
    }
    if browser_open {
        assert!(
            blockers.iter().any(|b| b.contains("Browser Takeover")),
            "DST failed on SEED={seed} step={step}: idle_blockers missed open Browser Takeover ({blockers:?})"
        );
        assert!(
            !is_globally_idle(store),
            "DST failed on SEED={seed} step={step}: is_globally_idle true while Browser Takeover open"
        );
    }
    if remote_busy || remote_attachments > 0 {
        assert!(
            blockers
                .iter()
                .any(|b| b.contains("Remote") || b.contains("remote attachment")),
            "DST failed on SEED={seed} step={step}: idle_blockers missed active Remote ({blockers:?})"
        );
        assert!(
            !is_globally_idle(store),
            "DST failed on SEED={seed} step={step}: is_globally_idle true while Remote active"
        );
    }

    // 3. `UpdateState` `notice` + `last_error` truthfulness invariant.
    store.update.with_untracked(|u| {
        if u.last_error.is_some()
            && u.notice.is_some()
            && !u.applying
            && !u.checking
            && u.applied_version.is_none()
        {
            assert_eq!(
                u.popover_phase(),
                UpdatePopoverPhase::Failed,
                "DST failed on SEED={seed} step={step}: Update last_error hidden behind Available notice"
            );
            assert!(
                u.has_pill(),
                "DST failed on SEED={seed} step={step}: Update pill missing while error+notice set"
            );
            assert!(
                !u.wants_idle_apply(),
                "DST failed on SEED={seed} step={step}: Update wants_idle_apply true despite last_error"
            );
            assert!(
                u.compact_version_status().contains("Update failed"),
                "DST failed on SEED={seed} step={step}: compact_version_status hid update failure: {}",
                u.compact_version_status()
            );
        }
    });

    // 4. Companion off-state overlay hygiene invariant.
    store.companion.with_untracked(|c| {
        if !c.tier.is_active() {
            assert!(
                !c.overlay.visible && !c.overlay.enabled,
                "DST failed on SEED={seed} step={step}: Companion overlay remained visible/enabled while Off"
            );
            assert_eq!(
                c.remaining_idle_secs, 0,
                "DST failed on SEED={seed} step={step}: Companion remaining_idle_secs non-zero while Off"
            );
        }
    });
}

fn run_single_gui_seed(seed: u64) {
    let mut rng = SplitMix64::seed_from_u64(seed);
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        (view(), store)
    });

    let mut intent_rx = harness.with_agent(move |_| {
        store.set_workstation_cli_runner(Arc::new(HermeticWorkstationRunner));
        let rx = store.record_intents();
        store
            .instances
            .set(vec![managed_live_instance("boot-dst-main", true)]);
        store.focus.set(Some("boot-dst-main".into()));
        store.workstation.update(|w| {
            w.status = Some(sample_vm_status(true, false));
        });
        store.companion.update(|c| {
            c.tcc = CompanionTccStatus {
                platform_supported: true,
                screen_recording: TccPermissionState::Granted,
                accessibility: TccPermissionState::Granted,
            };
        });
        rx
    });

    let mut expected_in_flight: usize = 0;
    let mut expected_toggling = false;
    let mut sim_now_ms: i64 = 1_750_000_000_000;
    let mut sim_instant = Instant::now();
    let mut vm_cancel_token: Option<WorkstationCancelToken> = None;

    for step in 0..STEPS_PER_SEED {
        let action = rng.range(10);
        match action {
            // 0: Toggle placement (`LocalHostNative` vs `LocalVm`) and test `LocalVm` fail-closed guards.
            0 => {
                let to_vm = rng.bool_p(3, 5);
                let backend_avail = rng.bool_p(2, 3);
                harness.with_agent(move |_| {
                    store.workstation.update(|w| {
                        w.status = Some(sample_vm_status(backend_avail, false));
                    });
                    store.select_workstation_placement(if to_vm {
                        WorkstationPlacement::LocalVm
                    } else {
                        WorkstationPlacement::LocalHostNative
                    });
                    if to_vm {
                        // Invariant: LocalVm NEVER silently downgrades to LocalHostNative.
                        assert_eq!(
                            store.workstation.with_untracked(|w| w.placement),
                            WorkstationPlacement::LocalVm,
                            "DST failed on SEED={seed} step={step}: LocalVm downgraded silently"
                        );
                        // Invariant: LocalVm NEVER allows `attach_canonical_if_live`.
                        let before_count = store.instances.with_untracked(Vec::len);
                        store.attach_canonical_if_live();
                        assert_eq!(
                            store.instances.with_untracked(Vec::len),
                            before_count,
                            "DST failed on SEED={seed} step={step}: attach_canonical_if_live attached under LocalVm"
                        );
                        // Invariant: LocalVm NEVER allows Local Host-Native remote spawn.
                        let (in_flight_before, toggling_before) =
                            store.remote.with_untracked(|r| (r.in_flight, r.reachability_toggling));
                        store.toggle_remote_reachability(true);
                        let (in_flight_after, toggling_after, err_after) =
                            store.remote.with_untracked(|r| {
                                (r.in_flight, r.reachability_toggling, r.last_error.clone())
                            });
                        assert_eq!(
                            in_flight_after, in_flight_before,
                            "DST failed on SEED={seed} step={step}: LocalVm remote enable mutated in_flight"
                        );
                        assert_eq!(
                            toggling_after, toggling_before,
                            "DST failed on SEED={seed} step={step}: LocalVm allowed reachability toggle"
                        );
                        if !toggling_before {
                            assert!(
                                err_after.is_some(),
                                "DST failed on SEED={seed} step={step}: LocalVm remote enable failed without error"
                            );
                        }
                    }
                });
                while let Ok(intent) = intent_rx.try_recv() {
                    if to_vm {
                        assert!(
                            !matches!(intent, Intent::Attach { .. }),
                            "DST failed on SEED={seed} step={step}: Intent::Attach emitted under LocalVm"
                        );
                    }
                }
            }

            // 1: Start or complete a Workstation VM operation.
            1 => {
                let start_op = rng.bool_p(3, 5);
                if start_op {
                    let op = match rng.range(4) {
                        0 => WorkstationOperation::Boot,
                        1 => WorkstationOperation::Snapshot,
                        2 => WorkstationOperation::Rollback,
                        _ => WorkstationOperation::Stop,
                    };
                    let token = WorkstationCancelToken::new();
                    let token_store = token.clone();
                    harness.with_agent(move |_| {
                        store.workstation_runtime.with(|rt| {
                            rt.active_cancel = Some(token_store);
                        });
                        store.workstation.update(|w| {
                            let _ = w.begin_operation(op);
                        });
                    });
                    vm_cancel_token = Some(token);
                } else {
                    harness.with_agent(move |_| {
                        store.workstation.update(|w| {
                            if let Some(flight) = w.in_flight {
                                let _ = w.apply_status_response(
                                    flight.request_id,
                                    flight.op,
                                    Ok(sample_vm_status(true, false)),
                                );
                            }
                        });
                    });
                    vm_cancel_token = None;
                }
            }

            // 2: Open Browser Takeover, refresh frame / release takeover, and feed `reject_write`.
            2 => {
                let do_release = rng.bool_p(1, 2);
                let do_resume = rng.bool_p(1, 2);
                let do_reject = rng.bool_p(2, 3);
                harness.with_agent(move |_| {
                    if !store.browser.with_untracked(|b| b.open) {
                        store.open_browser_viewport(
                            Some("boot-dst-main".into()),
                            Some("tab-1".into()),
                            None,
                        );
                        store.browser_drafts.update(|d| {
                            d.action_ref_draft = "e1".into();
                        });
                    } else if do_release {
                        if do_resume {
                            store.resume_agent_after_takeover();
                        } else {
                            store.cancel_browser_takeover();
                        }
                    } else {
                        store.refresh_browser_frame();
                    }
                });
                let mut captured = Vec::new();
                while let Ok(intent) = intent_rx.try_recv() {
                    if let Intent::Browser(cmd) = intent {
                        captured.push(cmd);
                    }
                }
                if do_reject && !captured.is_empty() {
                    harness.with_agent(move |_| {
                        for cmd in captured {
                            let is_frame = matches!(cmd.op, BrowserOp::RefreshFrame { .. });
                            let is_ctl = matches!(
                                cmd.op,
                                BrowserOp::Ctl { .. } | BrowserOp::ReleaseTakeover { .. }
                            );
                            let req_id = cmd.request_id;
                            let rejected =
                                reject_intent(cmd, "Agent unavailable. Operation withheld.".into());
                            store.apply_browser_update(rejected);
                            store.browser.with_untracked(|b| {
                                if is_frame && b.frame_request_id == req_id {
                                    assert!(
                                        !b.loading_frame,
                                        "DST failed on SEED={seed} step={step}: reject_write left loading_frame wedged"
                                    );
                                }
                                if is_ctl {
                                    assert!(
                                        b.pending_resolution.as_ref().is_none_or(|p| p.request_id != req_id),
                                        "DST failed on SEED={seed} step={step}: reject_write left pending_resolution wedged"
                                    );
                                }
                            });
                        }
                    });
                }
            }

            // 3: Close Browser Takeover viewport explicitly.
            3 => {
                harness.with_agent(move |_| {
                    store.close_browser_viewport();
                });
            }

            // 4: `request_quit` -> Keep Running (`cancel_shutdown`) MUST preserve VM ops & Browser Takeover.
            4 => {
                let token_before = vm_cancel_token.clone();
                harness.with_agent(move |_| {
                    let vm_busy_before = store.workstation.with_untracked(|w| w.is_busy());
                    let browser_open_before = store.browser.with_untracked(|b| b.open);
                    let draft_before = store
                        .browser_drafts
                        .with_untracked(|d| d.action_ref_draft.clone());

                    // Ensure an active managed instance triggers confirmation rather than immediate quit.
                    store.instances.update(|list| {
                        if let Some(inst) = list.first_mut() {
                            inst.snap.activity = Activity::Running;
                        }
                    });

                    store.request_quit();
                    assert!(
                        store.confirm_quit.get_untracked(),
                        "DST failed on SEED={seed} step={step}: request_quit skipped confirmation while managed work active"
                    );
                    assert!(
                        !store.quitting.get_untracked(),
                        "DST failed on SEED={seed} step={step}: request_quit entered quitting during confirmation"
                    );
                    assert_eq!(
                        store.workstation.with_untracked(|w| w.is_busy()),
                        vm_busy_before,
                        "DST failed on SEED={seed} step={step}: request_quit cancelled VM op prematurely"
                    );
                    assert_eq!(
                        store.browser.with_untracked(|b| b.open),
                        browser_open_before,
                        "DST failed on SEED={seed} step={step}: request_quit closed Browser Takeover prematurely"
                    );

                    // Click "Keep Running" (`cancel_shutdown`).
                    store.cancel_shutdown();
                    assert!(
                        !store.confirm_quit.get_untracked() && !store.quitting.get_untracked(),
                        "DST failed on SEED={seed} step={step}: Keep Running did not dismiss quit confirmation"
                    );
                    assert_eq!(
                        store.workstation.with_untracked(|w| w.is_busy()),
                        vm_busy_before,
                        "DST failed on SEED={seed} step={step}: Keep Running cancelled VM op"
                    );
                    if let Some(tok) = &token_before {
                        assert!(
                            !tok.is_cancelled(),
                            "DST failed on SEED={seed} step={step}: Keep Running triggered VM cancel token"
                        );
                    }
                    assert_eq!(
                        store.browser.with_untracked(|b| b.open),
                        browser_open_before,
                        "DST failed on SEED={seed} step={step}: Keep Running cleared open Browser Takeover"
                    );
                    assert_eq!(
                        store
                            .browser_drafts
                            .with_untracked(|d| d.action_ref_draft.clone()),
                        draft_before,
                        "DST failed on SEED={seed} step={step}: Keep Running wiped Browser drafts"
                    );
                });
            }

            // 5: Concurrent `remote.in_flight` starts, completions, toggle overlap & non-underflow.
            5 => match rng.range(5) {
                0 => {
                    expected_in_flight += 1;
                    harness.with_agent(move |_| store.remote.update(RemoteState::begin_op));
                }
                1 => {
                    // Including deliberate spurious finish_op when expected_in_flight == 0 (saturating check).
                    expected_in_flight = expected_in_flight.saturating_sub(1);
                    harness.with_agent(move |_| store.remote.update(RemoteState::finish_op));
                }
                2 => {
                    let started = harness.with_agent(move |_| {
                        let mut ok = false;
                        store.remote.update(|r| ok = r.begin_reachability_toggle());
                        ok
                    });
                    if started {
                        assert!(
                            !expected_toggling,
                            "DST failed on SEED={seed} step={step}: overlapping reachability toggle allowed"
                        );
                        expected_toggling = true;
                        expected_in_flight += 1;
                    } else {
                        assert!(
                            expected_toggling,
                            "DST failed on SEED={seed} step={step}: idle reachability toggle rejected"
                        );
                    }
                }
                3 => {
                    if expected_toggling {
                        expected_toggling = false;
                        expected_in_flight = expected_in_flight.saturating_sub(1);
                    }
                    harness.with_agent(move |_| {
                        store.remote.update(RemoteState::finish_reachability_toggle);
                    });
                }
                _ => {
                    let attach = rng.bool_p(1, 2);
                    harness.with_agent(move |_| {
                        store.remote.update(|r| {
                            if attach {
                                r.begin_attach("peer-dst-1", "Studio", None);
                                r.apply_attach_ready(
                                    "peer-dst-1",
                                    "Studio",
                                    "boot-remote-1".into(),
                                    "lease-1".into(),
                                    7,
                                    "iroh-direct".into(),
                                );
                            } else {
                                let _ = r.remove_attachment_for_peer("peer-dst-1");
                            }
                        });
                    });
                }
            },

            // 6: `Update` `notice` + `last_error` + idle-update state transitions.
            6 => {
                let sub = rng.range(5);
                sim_instant += Duration::from_secs(10);
                let now = sim_instant;
                harness.with_agent(move |_| {
                    store.update.update(|u| match sub {
                        0 => {
                            u.policy = UpdatePolicy::AutoWhenIdle;
                            let seq = u.check_seq;
                            let ch = u.channel;
                            let _ = u.apply_check_outcome(
                                seq,
                                ch,
                                false,
                                Ok(UpdateReport {
                                    channel: ch.as_str().into(),
                                    current_version: "0.2.0".into(),
                                    target_version: "0.3.0".into(),
                                    update_available: true,
                                    updated: false,
                                    app_current_version: Some("0.2.0".into()),
                                    app_update_available: true,
                                    app_updated: false,
                                    app_path: None,
                                    release_url: None,
                                }),
                            );
                        }
                        1 => {
                            // Failed install while notice is present: `last_error` must win over `Available`!
                            let _ = u.apply_install_outcome(Err("checksum mismatch".into()));
                        }
                        2 => {
                            u.queue_deferred_update();
                        }
                        3 => {
                            let (act, _) = u.step_idle_update(false, now, IDLE_DEBOUNCE);
                            assert_eq!(
                                act,
                                IdleUpdateAction::None,
                                "DST failed on SEED={seed} step={step}: step_idle_update acted while busy"
                            );
                            assert!(
                                u.idle_since.is_none(),
                                "DST failed on SEED={seed} step={step}: idle_since retained while busy"
                            );
                        }
                        _ => {
                            let next_ch = if u.channel == ReleaseChannel::Stable {
                                ReleaseChannel::Beta
                            } else {
                                ReleaseChannel::Stable
                            };
                            if let Some((seq, _)) = u.request_channel_switch(next_ch) {
                                let _ = u.finish_channel_switch(seq, Err("network timeout".into()));
                            }
                        }
                    });
                });
            }

            // 7: Companion Tier 1 / Tier 2 activation.
            7 => {
                let tier = if rng.bool_p(1, 2) {
                    CompanionTier::Tier1ReadOnly
                } else {
                    CompanionTier::Tier2Interactive
                };
                let timeout_secs = 60 + (rng.range(4) as u64) * 30;
                let now_ms = sim_now_ms;
                let secure_input = rng.bool_p(1, 4);
                harness.with_agent(move |_| {
                    store.companion.update(|c| {
                        c.apply_activated(
                            format!("sess-s{seed}-{step}"),
                            tier,
                            CompanionTransport::LocalUnix {
                                boot_id: "boot-dst-main".into(),
                                runtime_dir: PathBuf::from("/tmp/alan-dst-main"),
                                label: "dst".into(),
                            },
                            "2099-01-01T00:00:00Z".into(),
                            timeout_secs,
                            now_ms,
                            secure_input,
                        );
                    });
                });
            }

            // 8: Companion idle tick, screen-lock, Takeover, or target-lost revocation.
            8 => {
                let fault = rng.range(4);
                sim_now_ms += if fault == 0 { 200_000 } else { 15_000 };
                let now_ms = sim_now_ms;
                harness.with_agent(move |_| match fault {
                    0 => {
                        let mut expired = false;
                        store.companion.update(|c| {
                            if c.tier.is_active() {
                                let out = c.tick(now_ms, Some(999.0), false);
                                expired = out.expired;
                                if expired {
                                    // Expired lease must NEVER resurrect on subsequent human activity.
                                    assert!(
                                        !c.record_human_activity(now_ms),
                                        "DST failed on SEED={seed} step={step}: expired companion lease resurrected"
                                    );
                                }
                            }
                        });
                        if expired {
                            store.revoke_companion(CompanionRevocationReason::IdleTimeout, None);
                        }
                    }
                    1 => {
                        store.revoke_companion(
                            CompanionRevocationReason::ScreenLocked,
                            Some("screen locked".into()),
                        );
                    }
                    2 => {
                        store.trigger_companion_takeover("DST global hotkey");
                    }
                    _ => {
                        store.on_companion_target_lost("boot-dst-main");
                    }
                });
            }

            // 9: Clear all blockers transiently and verify `idle_blockers` returns empty when truly idle.
            _ => {
                let had_vm = vm_cancel_token.take().is_some();
                let _ = had_vm;
                expected_in_flight = 0;
                expected_toggling = false;
                harness.with_agent(move |_| {
                    store.revoke_companion(CompanionRevocationReason::ClientToggleOff, None);
                    store.close_browser_viewport();
                    store.workstation.update(|w| {
                        let _ = w.cancel_in_flight();
                    });
                    store.remote.update(|r| {
                        r.in_flight = 0;
                        r.reachability_toggling = false;
                        r.attachments.clear();
                    });
                    store.instances.update(|list| {
                        let now = Instant::now();
                        for inst in list {
                            inst.snap.activity = Activity::Idle;
                            inst.snap.requests.clear();
                            inst.snap.observed = Some(now);
                            inst.snap.peers_observed = Some(now);
                        }
                    });
                    assert!(
                        idle_blockers(store).is_empty() && is_globally_idle(store),
                        "DST failed on SEED={seed} step={step}: idle_blockers non-empty when all subsystems idle: {:?}",
                        idle_blockers(store)
                    );
                });
            }
        }

        harness.with_agent(move |_| {
            assert_invariants(seed, step, store, expected_in_flight, expected_toggling);
        });
    }

    // End-of-seed `quit_now` invariant check (guard `stop_failures` so headless test stays alive).
    let final_token = vm_cancel_token.clone();
    harness.with_agent(move |_| {
        store.stop_failures.set(vec!["dst-test-hold".into()]);
        store.quit_now();
        assert!(
            store.quitting.get_untracked(),
            "DST failed on SEED={seed}: quit_now did not set quitting"
        );
        assert!(
            !store.confirm_quit.get_untracked(),
            "DST failed on SEED={seed}: quit_now left confirm_quit open"
        );
        assert!(
            !store.browser.with_untracked(|b| b.open),
            "DST failed on SEED={seed}: quit_now left Browser Takeover open"
        );
        assert!(
            store.browser_drafts.with_untracked(|d| d.is_empty()),
            "DST failed on SEED={seed}: quit_now failed to wipe Browser drafts"
        );
        assert!(
            !store.workstation.with_untracked(|w| w.is_busy()),
            "DST failed on SEED={seed}: quit_now left Workstation VM op active"
        );
        if let Some(tok) = &final_token {
            assert!(
                tok.is_cancelled(),
                "DST failed on SEED={seed}: quit_now did not cancel active VM token"
            );
        }
        assert!(
            store
                .companion
                .with_untracked(|c| !c.tier.is_active() && !c.overlay.visible),
            "DST failed on SEED={seed}: quit_now did not revoke Companion and hide overlay"
        );
    });
}

#[test]
fn deterministic_gui_store_fault_simulation() {
    let seeds = selected_seeds();
    assert!(
        std::env::var("ALAN_DST_SEED").is_ok() || seeds.len() >= 100,
        "GUI DST must execute at least 100 deterministic seeds by default"
    );
    for seed in seeds {
        run_single_gui_seed(seed);
    }
}

#[test]
fn worker_reject_write_unwedges_browser_frame_and_takeover_release() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        (view(), store)
    });
    let (bridge, mut updates) = Bridge::start();

    harness.with_agent(move |_| {
        store
            .instances
            .set(vec![managed_live_instance("boot-unattached", false)]);
        store.focus.set(Some("boot-unattached".into()));
        store.open_browser_viewport(Some("boot-unattached".into()), Some("tab-1".into()), None);
        store.browser.update(|b| {
            b.loading_frame = true;
            b.frame_request_id = 41;
            b.pending_resolution = Some(crate::browser::PendingTakeoverResolution {
                request_id: 42,
                approve: true,
                linked_attention: None,
                active_yield_id: Some("y-browser-1".into()),
            });
        });
    });

    // Dispatch Browser intents to the real worker for an unattached boot key so
    // `worker::reject_write` runs directly on the worker thread.
    bridge.send(Intent::Browser(crate::browser::BrowserIntent {
        key: "boot-unattached".into(),
        request_id: 41,
        op: BrowserOp::RefreshFrame {
            tab_id: "tab-1".into(),
        },
    }));
    bridge.send(Intent::Browser(crate::browser::BrowserIntent {
        key: "boot-unattached".into(),
        request_id: 42,
        op: BrowserOp::ReleaseTakeover {
            tab_id: "tab-1".into(),
        },
    }));

    let mut received = Vec::new();
    for _ in 0..100 {
        while let Ok(upd) = updates.try_recv() {
            received.push(upd);
        }
        if received.len() >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        received.len(),
        2,
        "real worker::reject_write must emit fail-closed updates for both Browser intents"
    );

    harness.with_agent(move |_| {
        for upd in received {
            if let Update::Browser(browser_upd) = upd {
                store.apply_browser_update(browser_upd);
            }
        }
        store.browser.with_untracked(|b| {
            assert!(
                !b.loading_frame,
                "loading_frame remained wedged after worker::reject_write"
            );
            assert!(
                b.pending_resolution.is_none(),
                "pending_resolution remained wedged after worker::reject_write"
            );
            assert!(
                b.last_error.is_some(),
                "worker::reject_write must surface a truthful browser error"
            );
        });
    });
    drop(bridge);
}
