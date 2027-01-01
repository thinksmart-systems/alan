//! Last observed presentation for each open Agent, including offscreen windows.
//! Never installs a previous observation as command authority.
use super::*;
use crate::{client::Snapshot, state::Link, worker::Intent};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Default, PartialEq)]
pub(super) struct Frame {
    ticket: u64,
    pub snap: Option<Arc<Snapshot>>,
    pub live: String,
    pub offset: u64,
}

pub(super) fn input_title(messages: &[crate::model::Message]) -> Option<String> {
    use crate::model::Role;
    messages
        .iter()
        .find(|m| matches!(m.role, Role::User | Role::Command))
        .map(|m| crate::state::preview(&m.text, 52).replace('\n', " "))
}

impl Desktop {
    // The peer summary only carries the tail. It cannot name an open
    // conversation from the first message of that moving window.
    pub(super) fn agent_rows(self, instances: &[Instance]) -> Vec<agents_monitor::AgentEntry> {
        let mut rows = agents_monitor::project_agents(instances);
        self.frames.with(|frames| {
            for row in rows.iter_mut().filter(|r| !r.named) {
                let target = Target::Agent(row.instance_key.clone(), row.agent_path.clone());
                if let Some(snap) = frames.get(&target).and_then(|f| f.snap.as_deref())
                    && let Some(topic) = input_title(&snap.messages)
                {
                    row.title = topic;
                }
            }
        });
        rows
    }
}

fn open(store: Store) -> Vec<Target> {
    store.desktop.board.with(|b| {
        store.instances.with(|instances| {
            let mut open = Vec::new();
            for tile in &b.tiles {
                if let Target::Agent(k, path) | Target::Record(k, path) = &tile.target
                    && path
                        .strip_prefix("/agent/")
                        .is_some_and(|p| p.parse::<u64>().is_ok())
                    && instances
                        .iter()
                        .any(|i| i.key() == k && i.link == Link::Live)
                {
                    // Chat and Tape share the exact same observation ticket.
                    let agent = Target::Agent(k.clone(), path.clone());
                    if !open.contains(&agent) {
                        open.push(agent);
                    }
                }
            }
            open
        })
    })
}

pub(super) fn install(store: Store) {
    let paths = computed(move || open(store));
    effect(move || {
        let next = paths.get();
        untracked(move || store.sync_feeds(next));
    });
}

impl Store {
    pub(crate) fn sync_feeds(&self, next: Vec<Target>) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let frames = self.desktop.frames;
        let mut changed = std::collections::HashSet::new();
        let mut map = frames.get_untracked();
        map.retain(|t, _| {
            if next.contains(t) {
                return true;
            }
            if let Target::Agent(boot, _) = t {
                changed.insert(boot.clone());
            }
            false
        });
        for target in next {
            if let Target::Agent(key, agent) = &target
                && !map.contains_key(&target)
            {
                changed.insert(key.clone());
                let mut frame = Frame {
                    ticket: NEXT.fetch_add(1, Ordering::Relaxed),
                    ..Default::default()
                };
                if let Some(i) = self.instances.with_untracked(|list| {
                    list.iter()
                        .find(|i| i.key() == key && i.snap.agent == *agent && i.snap_current())
                        .cloned()
                }) {
                    frame.offset = self.live_watermark(key, i.output_watermark);
                    frame.snap = Some(Arc::new(i.snap));
                    frame.live = self
                        .live_output
                        .with_untracked(|m| m.get(key).cloned().unwrap_or_default());
                }
                map.insert(target, frame);
            }
        }
        if changed.is_empty() {
            return;
        }
        frames.set(map);
        for key in changed {
            let open = frames.with_untracked(|map| {
                map.iter()
                    .filter_map(|(t, f)| match t {
                        Target::Agent(k, p) if *k == key => Some((p.clone(), f.ticket)),
                        _ => None,
                    })
                    .collect()
            });
            self.send(Intent::ObserveAgents { key, open });
        }
    }

    pub(crate) fn record_frame(&self, key: &str, ticket: Option<u64>, snap: &Snapshot) {
        let target = Target::Agent(key.to_owned(), snap.agent.clone());
        let frames = self.desktop.frames;
        let Some(mut f) = frames.with_untracked(|m| m.get(&target).cloned()) else {
            return;
        };
        if ticket.is_some_and(|id| id != f.ticket)
            || f.snap
                .as_ref()
                .is_some_and(|prev| prev.observed > snap.observed)
        {
            return;
        }
        fn assistant(s: &Snapshot) -> Option<&crate::model::Message> {
            s.messages
                .last()
                .filter(|m| m.role == crate::model::Role::Assistant)
        }
        // A first observation can already include output from this tail.
        // A user input or unchanged heartbeat alone cannot retire live text.
        if assistant(snap).is_some_and(|m| f.snap.as_deref().and_then(assistant) != Some(m))
            || snap.activity != crate::model::Activity::Running
        {
            f.live = crate::model::output_suffix(&f.live, f.offset, snap.output_offset).to_owned();
            f.offset = f.offset.max(snap.output_offset);
        }
        f.snap = Some(Arc::new(snap.clone()));
        frames.update(|m| {
            m.insert(target, f);
        });
    }

    pub(crate) fn resume_tile_output(&self, key: &str, epoch: u64, watermark: u64) {
        let target = self.instances.with_untracked(|list| {
            list.iter()
                .find(|i| {
                    i.key() == key
                        && i.focus_epoch == epoch
                        && i.snap_current()
                        && i.link == Link::Live
                })
                .map(|i| Target::Agent(key.into(), i.snap.agent.clone()))
        });
        if let Some(target) = target
            && let Some(f) = self
                .desktop
                .frames
                .with_untracked(|m| m.get(&target).cloned())
            && !f.live.is_empty()
        {
            // The output tail can advance between a snapshot read and its delivery.
            self.replace_live_for(key, Some(watermark.max(f.offset)), Some(f.live));
        } else {
            self.clear_live_for(key, Some(watermark));
        }
    }

    pub(crate) fn tile_chunk(
        &self,
        key: String,
        agent: String,
        ticket: u64,
        end: u64,
        text: String,
    ) {
        let target = Target::Agent(key, agent);
        self.desktop.frames.update(|m| {
            if let Some(f) = m.get_mut(&target)
                && f.ticket == ticket
                && end > f.offset
            {
                f.live
                    .push_str(crate::model::output_suffix(&text, end, f.offset));
                f.offset = end;
            }
        });
    }
}

impl Desktop {
    // Keep terminal evidence available for a one-off child whose Tape is gone.
    pub(super) fn results_for(&self, store: Store, id: Id) -> Vec<String> {
        match self.board.with(|b| b.tile(id).map(|t| t.target.clone())) {
            Some(Target::Agent(boot, agent)) => store.child_results(&boot, &agent),
            _ => Vec::new(),
        }
    }

    pub(super) fn streaming(&self, target: &Target) -> String {
        self.frames.with(|records| {
            records
                .get(target)
                .map(|f| f.live.clone())
                .unwrap_or_default()
        })
    }
    pub(super) fn frame_status(&self, store: Store, target: &Target) -> String {
        if let Some(snap) = self
            .frames
            .with(|records| records.get(target)?.snap.clone())
        {
            if snap.child_issue.is_some() {
                return "unavailable".into();
            }
            if !crate::activity::fresh(snap.observed) {
                return "unknown".into();
            }
            if !snap.requests.is_empty() {
                return "needs you".into();
            }
            if !snap.requests_complete && snap.activity == crate::model::Activity::Idle {
                return "unknown".into();
            }
            return snap.activity.label().into();
        }
        if target
            .boot()
            .and_then(|key| instance(store, key))
            .is_some_and(|i| matches!(i.link, Link::Lost(_)))
        {
            "disconnected".into()
        } else {
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tape_keeps_the_chat_observation_until_both_tiles_close() {
        let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        h.with_agent(move |_| {
            let i = crate::agent_bridge::tests::mock_live_instance("host", "/agent/8", "/agent/8");
            store.instances.set(vec![i]);
            let agent = Target::Agent("host".into(), "/agent/8".into());
            let board = store.desktop.board;
            let mut chat = 0;
            board.update(|b| chat = b.open(agent.clone(), false));
            store.sync_feeds(open(store));
            let ticket = || store.desktop.frames.with(|frames| frames[&agent].ticket);
            let original = ticket();
            let mut tape = 0;
            board
                .update(|b| tape = b.open(Target::Record("host".into(), "/agent/8".into()), false));
            assert_eq!(open(store), vec![agent.clone()]);
            board.update(|b| b.dismiss(chat, true));
            store.sync_feeds(open(store));
            assert_eq!(ticket(), original);
            board.update(|b| b.dismiss(tape, true));
            store.sync_feeds(open(store));
            assert!(store.desktop.frames.with(|frames| frames.is_empty()));
        });
    }

    #[test]
    fn monitor_title_uses_the_open_agent_frame_while_peer_evidence_advances() {
        let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        h.with_agent(move |_| {
            let mut i =
                crate::agent_bridge::tests::mock_live_instance("host", "/agent/8", "/agent/8");
            let path = "/agent/9";
            let target = Target::Agent("host".into(), path.into());
            let messages = |s| {
                crate::model::parse_tape(
                    serde_json::json!({"kind":"message","role":"user","content":s})
                        .to_string()
                        .as_bytes(),
                    100,
                )
            };
            i.snap.processes.push(crate::model::ProcessNode {
                pid: 9,
                agent_path: path.into(),
                parent_pid: None,
                title: "Agent".into(),
                status: "running".into(),
            });
            i.snap.peers.push(crate::client::Peer {
                path: path.into(),
                messages: messages("later task"),
                ..Default::default()
            });
            store.sync_feeds(vec![target]);
            let snap = Snapshot {
                agent: path.into(),
                messages: messages("original task"),
                ..Default::default()
            };
            store.record_frame("host", None, &snap);
            let title = |inst: &Instance| {
                store
                    .desktop
                    .agent_rows(std::slice::from_ref(inst))
                    .into_iter()
                    .find(|r| r.agent_path == path)
                    .unwrap()
                    .title
            };
            assert_eq!(title(&i), "original task");
            i.snap.processes[0].title = "Review".into();
            assert_eq!(title(&i), "Review");
        });
    }

    #[test]
    fn cached_frame_survives_rapid_return_without_reauthorizing_its_decision() {
        let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        h.with_agent(move |_| {
            let mut i =
                crate::agent_bridge::tests::mock_live_instance("host", "/agent/8", "/agent/8");
            i.snap.observed = Some(std::time::Instant::now());
            i.snap.requests_complete = true;
            i.snap
                .requests
                .push(crate::model::PendingRequest::from_files(
                    "same", "approval", "Run?", "{}",
                ));
            let mut snap = i.snap.clone();
            let a = Target::Agent("host".into(), "/agent/8".into());
            store.instances.set(vec![i]);
            store.sync_feeds(vec![a.clone()]);
            let mut rx = store.record_intents();
            let shown = store.attention().remove(0);
            store.instances.update(|instances| {
                let i = &mut instances[0];
                let previous = i.focus_epoch;
                i.select_agent("/agent/9".into());
                i.select_agent("/agent/8".into());
                i.apply_snapshot(snap.clone(), previous);
            });
            assert!(store.desktop.frames.with(|m| m[&a].snap.is_some()));
            assert!(store.attention().is_empty());
            assert!(!store.respond(&shown, "approve"));
            assert!(rx.try_recv().is_err());
            store.instances.update(|instances| {
                let i = &mut instances[0];
                i.apply_snapshot(snap.clone(), i.focus_epoch);
            });
            assert!(store.respond(&shown, "approve"));
            assert!(matches!(rx.try_recv(), Ok(Intent::Respond { .. })));
            let status = || store.desktop.frame_status(store, &a);
            assert_eq!(status(), "needs you");
            store.desktop.frames.update(|frames| {
                let old = frames.get_mut(&a).unwrap().snap.as_mut().unwrap();
                Arc::make_mut(old).observed =
                    Some(std::time::Instant::now() - crate::worker::HEARTBEAT * 4);
            });
            assert_eq!(status(), "unknown");
            snap.observed = Some(std::time::Instant::now());
            snap.requests.clear();
            snap.requests_complete = false;
            snap.activity = crate::model::Activity::Idle;
            store.record_frame("host", None, &snap);
            assert_eq!(status(), "unknown");
        });
    }

    #[test]
    fn first_tape_commit_retires_only_the_covered_bytes_in_either_order() {
        let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        h.with_agent(move |_| {
            let target = Target::Agent("host".into(), "/agent/8".into());
            let mut snap = Snapshot {
                agent: "/agent/8".into(),
                activity: crate::model::Activity::Running,
                output_offset: 16,
                messages: crate::model::parse_tape(
                    r#"{"kind":"message","role":"assistant","content":"已发"}"#.as_bytes(),
                    10,
                ),
                ..Default::default()
            };
            for early in [true, false] {
                store.sync_feeds(vec![target.clone()]);
                let ticket = store.desktop.frames.with(|m| m[&target].ticket);
                let append = || {
                    store.tile_chunk(
                        "host".into(),
                        "/agent/8".into(),
                        ticket,
                        19,
                        "已发新".into(),
                    );
                };
                if early {
                    append();
                }
                store.record_frame("host", Some(ticket), &snap);
                if !early {
                    append();
                }
                assert_eq!(store.desktop.streaming(&target), "新");
                snap.output_offset = 19;
                store.record_frame("host", Some(ticket), &snap);
                assert_eq!(store.desktop.streaming(&target), "新");
                snap.output_offset = 16;
                store.sync_feeds(vec![]);
            }
        });
    }

    #[test]
    fn refocus_restores_the_chunk_and_its_byte_offset_together() {
        use crate::worker::Update;
        let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        h.with_agent(move |_| {
            let key = "host".to_owned();
            let agent = "/agent/8".to_owned();
            let target = Target::Agent(key.clone(), agent.clone());
            let mut host = crate::agent_bridge::tests::mock_live_instance(&key, "/agent/9", &agent);
            let epoch = host.select_agent(agent.clone()).unwrap();
            store.instances.set(vec![host]);
            store.focus.set(Some(key.clone()));
            store.sync_feeds(vec![target.clone()]);
            let ticket = store.desktop.frames.with(|m| m[&target].ticket);
            let output = |end_offset, text: &str| Update::Output {
                key: key.clone(),
                agent: agent.clone(),
                epoch,
                end_offset,
                text: text.into(),
            };
            // A snapshot started at byte 10. The tail reaches byte 13 while
            // the snapshot is in flight, before its focused delivery arrives.
            store.apply_batch(vec![
                Update::TileOutput {
                    key: key.clone(),
                    agent: agent.clone(),
                    ticket,
                    end_offset: 13,
                    text: "新".into(),
                },
                Update::Snapshot {
                    key: key.clone(),
                    epoch,
                    snap: Box::new(Snapshot {
                        agent: agent.clone(),
                        activity: crate::model::Activity::Running,
                        output_offset: 10,
                        ..Default::default()
                    }),
                },
                output(13, "新"),
                output(16, "增"),
            ]);
            assert_eq!(store.focused_live(), "新增");
        });
    }

    #[test]
    fn output_and_history_follow_the_open_process_and_not_the_keyboard() {
        let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        h.with_agent(move |_| {
            let a = Target::Agent("host".into(), "/agent/8".into());
            let b = Target::Agent("host".into(), "/agent/9".into());
            let other = Target::Agent("other".into(), "/agent/8".into());
            let hosts = vec![
                crate::agent_bridge::tests::mock_live_instance("host", "/agent/9", "/agent/8"),
                crate::agent_bridge::tests::mock_live_instance("other", "/agent/8", "/agent/8"),
            ];
            store.instances.set(hosts);
            store.focus.set(Some("host".into()));
            store.sync_feeds(vec![a.clone(), b.clone(), other.clone()]);
            let ticket = store.desktop.frames.with(|m| m[&a].ticket);
            let mut snap = Snapshot {
                agent: "/agent/8".into(),
                activity: crate::model::Activity::Running,
                ..Default::default()
            };
            store.record_frame("host", Some(ticket), &snap);
            let append = |end, s: &str| {
                store.tile_chunk("host".into(), "/agent/8".into(), ticket, end, s.into())
            };
            append(3, "新");
            append(3, "duplicate");
            append(6, "增");
            assert_eq!(store.desktop.streaming(&a), "新增");
            assert_eq!(store.desktop.streaming(&b), "");
            assert_eq!(store.desktop.streaming(&other), "");
            assert_eq!(store.focused().unwrap().agent_path(), "/agent/9");
            snap.output_offset = 6;
            snap.messages = crate::model::parse_tape(
                br#"{"kind":"message","role":"assistant","content":"done"}"#,
                10,
            );
            store.record_frame("host", Some(ticket), &snap);
            assert_eq!(store.desktop.streaming(&a), "");
            store.sync_feeds(vec![b.clone()]);
            store.sync_feeds(vec![a.clone(), b]);
            append(12, "stale");
            store.record_frame("host", Some(ticket), &snap);
            assert_eq!(store.desktop.streaming(&a), "");
            assert!(store.desktop.frames.with(|m| m[&a].snap.is_none()));
        });
    }
}
