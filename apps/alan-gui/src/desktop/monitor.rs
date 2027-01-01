//! The monitor is a global view. Looking at it must never retarget a draft.
use super::{
    Desktop, Target,
    agents_monitor::MonitorFilter,
    layout::Id,
    scope::{MachineScope, ScopeMatcher},
    surface,
};
use crate::{components::*, state::Store};
use nsh_core::prelude::*;

#[derive(Clone, PartialEq)]
pub(super) struct ReturnTo {
    active: Option<Id>,
    left: f32,
    viewport: f32,
    scope: MachineScope,
    opened: bool,
    owner: Target,
    temporary: bool,
    visit: Option<Id>,
}

impl Desktop {
    pub(crate) fn monitor_open(&self) -> bool {
        self.monitor_id().is_some()
    }

    fn monitor_id(&self) -> Option<Id> {
        self.board.with(|b| {
            b.visible()
                .find(|t| t.target == Target::Monitor)
                .map(|t| t.id)
        })
    }

    pub(super) fn monitor_visit(&self) -> Option<Id> {
        self.monitor_return
            .with(|r| r.as_ref().and_then(|r| r.visit))
    }

    pub(crate) fn scroll_to(&self, x: f32) {
        self.scroll_request.replace(Some(x));
        self.reveal.update(|n| *n += 1);
    }

    fn place_monitor(&self) -> Id {
        let mut id = 0;
        self.board.update(|b| {
            let active = b.active;
            id = b.open_from(None, Target::Monitor, false);
            b.active = active.or(Some(id));
        });
        id
    }
}

pub(super) fn install(store: Store) {
    let d = store.desktop;
    effect(move || {
        let Some((a, observed)) = d.root_review.get() else {
            return;
        };
        let same_root = store.with_focused(|i| {
            i.key() == a.key
                && i.link == crate::state::Link::Live
                && i.agent_path() == i.snap.root_agent
        }) == Some(true);
        if !same_root
            || store.stage_obscured()
            || store.yield_inspect_open.get()
            || store.stage_tab.get() != crate::state::StageTab::Conversation
        {
            d.root_review.set(None);
        } else if !crate::activity::fresh(Some(observed))
            || (store.root_review_observed(&a, observed) && !store.inline_attention().contains(&a))
        {
            d.root_review.set(None);
            store.toast.set(Some((
                "Check the current request in Monitor.".into(),
                false,
            )));
        }
    });
    effect(move || {
        // The shelf and Monitor share a draft. A replacement at the same request
        // path must retire the old draft and require a new review.
        let inspecting = store.yield_inspect_open.get();
        if (inspecting && !d.monitor_open())
            || store.yield_selection.get().is_some_and(|shown| {
                // An explicit visit switches focus before the destination
                // snapshot arrives. No request is actionable in that gap.
                // Preserve the draft only for that exact boot and Agent, then
                // check the entire request, including its review token.
                if !inspecting
                    && store.with_focused(|i| {
                        i.link == crate::state::Link::Live
                            && i.key() == shown.key
                            && i.agent.as_deref() == Some(shown.agent.as_str())
                            && !i.snap_current()
                    }) == Some(true)
                {
                    return false;
                }
                let list = if inspecting {
                    store.attention()
                } else {
                    store.inline_attention()
                };
                !list.contains(&shown)
            })
        {
            store.yield_inspect_open.set(false);
            store.answer_draft.set(String::new());
            store.yield_selection.set(None);
        }
    });
}

impl Store {
    // The focused Agent and the Host roster arrive independently. An older
    // roster cannot confirm or withdraw a question seen in the focused Agent.
    fn root_review_observed(
        &self,
        a: &crate::state::Attention,
        observed: std::time::Instant,
    ) -> bool {
        self.with_focused(|i| {
            i.key() == a.key
                && i.focused_root()
                && (if i.snap.agent == a.agent {
                    i.snap.observed
                } else {
                    i.snap.peers_observed
                }) >= Some(observed)
        }) == Some(true)
    }

    // A click on an already observed question leaves the existing control
    // mounted. Show progress only when actually waiting on the Host.
    pub(crate) fn checking_root_review(&self) -> bool {
        self.desktop.root_review.with(|pending| {
            pending
                .as_ref()
                .is_some_and(|(a, at)| !self.root_review_observed(a, *at))
        })
    }

    /// Only the active composer can consume this one-shot navigation.
    pub(crate) fn take_root_review(&self) -> bool {
        let Some((a, observed)) = self.desktop.root_review.get() else {
            return false;
        };
        if !crate::activity::fresh(Some(observed))
            || !self.root_review_observed(&a, observed)
            || !self.inline_attention().contains(&a)
        {
            return false;
        }
        self.select_yield(&a);
        self.desktop.root_review.set(None);
        true
    }

    /// Carry a reviewed request across a focus switch, never a queue position.
    pub(super) fn review_from_monitor(&self, a: &crate::state::Attention) {
        if !self.attention().contains(a) {
            return;
        }
        let root = self.instances.with_untracked(|list| {
            let i = list.iter().find(|i| i.key() == a.key)?;
            let s = &i.snap;
            if !s.root_known
                || !crate::activity::fresh(s.observed)
                || !s
                    .processes
                    .iter()
                    .any(|p| p.agent_path == s.root_agent && p.status == "running")
            {
                return None;
            }
            if a.agent != s.root_agent {
                a.request.review.as_deref().filter(|r| !r.is_empty())?;
                self.peer_label(i, &a.agent)?;
            }
            let observed = if s.agent == a.agent {
                s.observed
            } else {
                s.peers_observed
            };
            Some((s.root_agent.clone(), observed?))
        });
        let Some((root, observed)) = root else {
            self.review_yield(a);
            return;
        };
        batch(|| {
            self.visit_monitored_agent(&a.key, &root);
            if let Some(id) = self.desktop.active_id() {
                self.activate_tab(id, crate::state::StageTab::Conversation);
            }
            self.desktop.root_review.set(Some((a.clone(), observed)));
        });
    }

    fn return_point(&self) -> ReturnTo {
        let d = self.desktop;
        let scope = ScopeMatcher::for_store_untracked(*self);
        let (active, left, viewport) = d.board.with_untracked(|b| {
            let id = b.active.filter(|&id| {
                b.tile(id).is_some_and(|t| {
                    !t.hidden && t.target != Target::Monitor && scope.matches(&t.target)
                })
            });
            (
                id,
                id.map_or(0., |i| b.start_where(i, |t| scope.matches(&t.target)))
                    - d.scroll_x.get_untracked(),
                b.viewport,
            )
        });
        ReturnTo {
            active,
            left,
            viewport,
            scope: d.scope.get_untracked(),
            opened: !d.monitor_open(),
            owner: super::current(*self),
            temporary: false,
            visit: None,
        }
    }

    // Dock selection and title-bar drags can activate a restored monitor.
    pub(super) fn remember_monitor_origin(&self) {
        let d = self.desktop;
        if d.monitor_return
            .with_untracked(|r| r.as_ref().is_none_or(|r| r.visit.is_some()))
        {
            d.monitor_return.set(Some(self.return_point()));
        }
        self.attach_monitor_host_if_live();
    }

    pub(crate) fn show_monitor(&self, filter: MonitorFilter) {
        let d = self.desktop;
        d.menu.set(None);
        d.scope_open.set(false);
        self.remember_monitor_origin();
        d.monitor_filter.set(filter);
        self.yield_inspect_open.set(false);
        d.monitor_detail.set(None);
        d.monitor_order.set(None);
        let id = d.place_monitor();
        let m = ScopeMatcher::for_store_untracked(*self);
        d.scroll_to(d.board.with_untracked(|b| {
            b.reveal_where(id, d.scroll_x.get_untracked(), |t| m.matches(&t.target))
        }));
    }

    pub(crate) fn close_monitor(&self) {
        let d = self.desktop;
        if let Some(id) = untracked(|| d.monitor_id()) {
            let mut at = self.return_point();
            if d.active_id() == Some(id)
                && let Some(origin) = d.monitor_return.get_untracked()
                && let Some(previous) = origin.active
                && d.board
                    .with_untracked(|b| b.tile(previous).is_some_and(|t| !t.hidden))
            {
                self.activate(previous);
                at = origin;
            }
            d.monitor_return.set(None);
            d.monitor_detail.set(None);
            d.monitor_order.set(None);
            self.yield_inspect_open.set(false);
            self.dismiss(id, false);
            self.restore_position(&at);
        }
    }

    fn restore_position(&self, at: &ReturnTo) {
        let d = self.desktop;
        let m = ScopeMatcher::for_store_untracked(*self);
        if let Some(id) = at.active {
            d.scroll_to(d.board.with_untracked(|b| {
                let x = b.start_where(id, |t| m.matches(&t.target)) - at.left;
                if b.viewport == at.viewport {
                    x
                } else {
                    b.reveal_where(id, x, |t| m.matches(&t.target))
                }
            }));
        }
    }

    pub(crate) fn visit_monitored_agent(&self, key: &str, agent: &str) {
        self.visit_monitored_source(key, agent, None);
    }

    pub(crate) fn visit_monitored_source(&self, key: &str, agent: &str, evidence: Option<&str>) {
        let d = self.desktop;
        let mut origin = d
            .monitor_return
            .get_untracked()
            .unwrap_or_else(|| self.return_point());
        self.yield_inspect_open.set(false);
        d.monitor_detail.set(None);
        d.monitor_order.set(None);
        if let Some(path) = self.live_agent(key, agent) {
            let from = untracked(|| d.monitor_id());
            let target = match evidence {
                Some(_) => Target::Namespace(key.into()),
                None => Target::Agent(key.into(), path.clone()),
            };
            origin.temporary = !d
                .board
                .with_untracked(|b| b.visible().any(|t| t.target == target));
            if let Some(source) = evidence {
                self.browse_from(from, key.into(), format!("{path}/{source}"));
            } else {
                self.open_tile_from(from, target, false);
            }
            origin.visit = d.active_id();
            if from.is_some() && origin.active.is_some() {
                d.monitor_return.set(Some(origin));
            }
        } else {
            self.toast
                .set(Some(("Agent no longer available".into(), false)));
        }
    }

    pub(crate) fn exit_monitor(&self) -> bool {
        let d = self.desktop;
        if d.monitor_detail.get_untracked().is_some() || d.monitor_order.get_untracked().is_some() {
            d.monitor_detail.set(None);
            d.monitor_order.set(None);
            return true;
        }
        let Some(at) = d.monitor_return.get_untracked() else {
            return false;
        };
        d.monitor_return.set(None);
        let destination = at.active.filter(|&i| {
            d.board
                .with_untracked(|b| b.tile(i).is_some_and(|t| !t.hidden))
        });
        if at.visit.is_none()
            && let Some(id) = destination
            && d.active_id() != Some(id)
        {
            self.activate(id);
        }
        if at.opened {
            self.close_monitor();
        }
        if let Some(id) = destination {
            if let Some(visited) = at.visit {
                // Files and Diff select an instance, not the Agent that owned
                // its draft. Restore that attachment before selecting the view.
                let previous = match &at.owner {
                    Target::Agent(key, path) if at.owner != super::current(*self) => {
                        let Some(path) = self.live_agent(key, path) else {
                            self.toast.set(Some((
                                "Original Agent is no longer available".into(),
                                false,
                            )));
                            return true;
                        };
                        Some((key, path))
                    }
                    _ => None,
                };
                batch(|| {
                    if let Some((key, path)) = previous {
                        self.focus_agent(key, path);
                    }
                    d.scope.set(at.scope.clone());
                    self.activate(id);
                    if at.temporary {
                        self.dismiss(visited, false);
                    }
                });
            }
            self.restore_position(&at);
        }
        true
    }
}

pub(super) fn controls(store: Store, id: Id, monitor: bool) -> View {
    let d = store.desktop;
    if monitor {
        return surface::tag_button("Toggle list and detail width", move || {
            let wide = store.scoped_width(id) >= 500.;
            d.board.update(|b| {
                if let Some(t) = b.tiles.iter_mut().find(|t| t.id == id) {
                    t.width = (!wide).then_some(532.);
                    t.restore_left = None;
                }
            });
        })
        .test_id("alan.monitor.expand")
        .child(symbol(
            include_str!("../../assets/iconmcp/split-editor.path"),
            ink::muted,
        ));
    }
    row().child(when(
        move || d.monitor_visit() == Some(id),
        move || {
            surface::tag_button("Return to previous work · Esc", move || {
                store.exit_monitor();
            })
            .child(small("Back"))
        },
    ))
}

#[test]
fn visit_from_files_returns_to_the_original_agent_and_its_draft() {
    use crate::agent_bridge::tests::mock_live_instance;
    use crate::model::ProcessNode;
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        super::install(store);
        (super::render(store), store)
    });
    let root = Target::Agent("host".into(), "/agent/1".into());
    harness.with_agent(move |_| {
        let inst = mock_live_instance("host", "/agent/1", "/agent/1");
        store.instances.set(vec![inst]);
        store.open_tile(root, false);
    });
    let census = move |count, complete| {
        let i = store.focused().unwrap();
        let mut snap = i.snap;
        snap.observed = Some(std::time::Instant::now());
        snap.census_complete = complete;
        snap.processes = (1..=count)
            .map(|pid| ProcessNode {
                pid,
                agent_path: format!("/agent/{pid}"),
                parent_pid: (pid == 2).then_some(1),
                title: format!("Task {pid}"),
                status: "running".into(),
            })
            .collect();
        store.apply_batch(vec![crate::worker::Update::Snapshot {
            key: "host".into(),
            epoch: i.focus_epoch,
            snap: Box::new(snap),
        }]);
    };
    harness.with_agent(move |_| census(1, false));
    harness.with_agent(move |_| {
        assert!(!store.desktop.monitor_open());
        census(34, false);
    });
    harness.with_agent(move |_| {
        assert!(!store.desktop.monitor_open());
        census(2, true);
    });
    harness.with_agent(move |_| {
        assert!(!store.desktop.monitor_open());
        store.open_tile(Target::Agent("host".into(), "/agent/2".into()), false);
    });
    harness.with_agent(move |_| {
        store.draft.set("second".into());
        let monitor = store.desktop.place_monitor();
        store.activate(monitor);
        store.close_view(monitor);
    });
    harness.with_agent(move |_| {
        assert_eq!(store.focused().unwrap().agent_path(), "/agent/2");
        assert_eq!(store.draft.get(), "second");
        store.dismiss(store.desktop.active_id().unwrap(), true);
    });
    harness.with_agent(move |_| {
        assert!(!store.desktop.monitor_open());
        store.open_agents_monitor();
        store.visit_monitored_agent("host", "/agent/1");
        assert!(store.exit_monitor());
        assert!(!store.desktop.monitor_open());
        store.draft.set("unfinished".into());
        let files = Target::Namespace("host".into());
        store.open_tile(files.clone(), false);
        let pinned = store.desktop.place_monitor();
        store.activate(pinned);
        assert!(store.exit_monitor());
        assert_eq!(store.active_target(), Some(files));
        store.close_monitor();
        store.open_agents_monitor();
        store.show_monitor(MonitorFilter::Running);
        store.activate(pinned); // Dock selection
        store.activate(pinned); // title-bar drag
        store.visit_monitored_agent("host", "/agent/2");
        let visited = store.desktop.active_id().unwrap();
        store.activate(visited);
        store.activate_tab(visited, crate::state::StageTab::Tape);
    });
    harness.with_agent(move |_| {
        assert_eq!(store.focused().unwrap().agent_path(), "/agent/2");
        assert!(store.exit_monitor());
    });
    harness.with_agent(move |_| {
        assert_eq!(store.focused().unwrap().agent_path(), "/agent/1");
        assert_eq!(store.draft.get(), "unfinished");
        assert_eq!(
            store.active_target(),
            Some(Target::Namespace("host".into()))
        );
        assert!(!store.desktop.board.with(|b| {
            b.visible()
                .any(|t| matches!(&t.target,Target::Agent(_,a) if a=="/agent/2"))
        }));
        store.open_agents_monitor();
        store.visit_monitored_agent("host", "/agent/2");
    });
    harness.with_agent(move |_| {
        store
            .instances
            .update(|list| list[0].snap.processes[0].status = "exited".into());
        assert!(store.exit_monitor());
        let visited = Target::Agent("host".into(), "/agent/2".into());
        assert_eq!(store.active_target(), Some(visited));
        let (message, _) = store.toast.get().expect("missing return target");
        assert!(message.contains("Original Agent"));
    });
}

// Read-only replay. Times are fixture seconds, not wall-clock latency.
// Compare the old connection signal with the observed request on each frame.
#[test]
fn queued_runner_only_interrupts_for_the_original_decision() {
    use super::agents_monitor::{AgentState, MonitorSummary, project_agents};
    use crate::agent_bridge::tests::mock_live_instance;
    use crate::model::{Activity, PendingRequest};

    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        super::install(store);
        (super::render(store), store)
    });
    h.with_agent(move |_| {
        let mut i = mock_live_instance("boot", "/agent/1", "/agent/1");
        i.snap.root_known = true;
        i.snap.delegation = super::delegation::parse_control(b"waiting 7");
        store.instances.set(vec![i]);
        store.open_tile(Target::Agent("boot".into(), "/agent/1".into()), false);
    });
    let mut intents = h.with_agent(move |_| {
        store.draft.set("unrelated".into());
        store.record_intents()
    });
    let mut legacy_false = 0;
    let mut receipts = Vec::new();
    let mut visible = false;
    use AgentState::{Idle, NeedsYou, Running, Unknown};
    for (second, expected) in [
        (0, Running),
        (3599, Running), // remote job still queued
        (3600, Unknown), // failure, request listing interrupted
        (3601, NeedsYou),
        (3602, NeedsYou), // recovered listing, duplicate frame
        (3603, Idle),
        (3604, Idle),
    ] {
        h.with_agent(move |_| {
            let i = store.focused().unwrap();
            let mut snap = i.snap;
            snap.observed = Some(std::time::Instant::now());
            snap.activity = if second < 3600 {
                Activity::Running
            } else {
                Activity::Idle
            };
            snap.requests_complete = second != 3600;
            snap.requests.clear();
            if (3601..3603).contains(&second) {
                snap.requests.push(PendingRequest::from_files(
                    "r0",
                    "confirmation",
                    "Retry?",
                    "",
                ));
            }
            store.apply_batch(vec![crate::worker::Update::Snapshot {
                key: "boot".into(),
                epoch: i.focus_epoch,
                snap: Box::new(snap),
            }]);
        });
        let (legacy, count, receipt) = h.with_agent(move |_| {
            let rows = store.instances.with(|list| project_agents(list));
            let counts = MonitorSummary::from_entries(&rows);
            assert_eq!((counts.total, counts.external), (1, 1));
            assert_eq!(rows[0].state, expected);
            assert!(
                rows[0]
                    .state_evidence()
                    .contains("Client access · read-only")
            );
            let pending = rows[0].pending_requests > 0;
            assert_eq!(counts.needs_you, usize::from(pending));
            assert!(store.desktop.owner.get() == Target::Agent("boot".into(), "/agent/1".into()));
            assert!(!store.desktop.monitor_open());
            assert_eq!(store.draft.get(), "unrelated");
            (
                matches!(rows[0].delegation, Some(("grant", _))) && !pending,
                counts.needs_you,
                store.attention().first().map(|a| a.identity()),
            )
        });
        legacy_false += usize::from(legacy);
        if count > 0 && !visible {
            receipts.push((second, receipt.unwrap()));
        }
        visible = count > 0;
    }
    assert_eq!(legacy_false, 5);
    assert_eq!(receipts, [(3601, "boot:/agent/1/requests/r0".into())]);
    assert!(
        intents.try_recv().is_err(),
        "passive observation emitted work"
    );
}
