//! UI-thread store: discardable view state plus the latest owner projections.
//! Signals live on the engine thread; the worker reaches them only through
//! [`Update`] messages applied here.

use nsh_core::prelude::*;

use crate::client::Snapshot;
use crate::discovery::{Candidate, attach_command, discover, search_roots};
use crate::model::{Activity, PendingRequest};
use crate::worker::{Bridge, Intent, Key, Update};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Attaching,
    Live,
    Lost(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instance {
    pub candidate: Candidate,
    pub agent: Option<String>,
    pub link: Link,
    pub snap: Snapshot,
    /// Assistant text streamed since the last Tape commit.
    pub live: String,
}

impl Instance {
    pub fn key(&self) -> &str {
        &self.candidate.status.boot_id
    }

    pub fn label(&self) -> String {
        format!("alan · {}", self.candidate.short_id())
    }

    pub fn agent_path(&self) -> String {
        self.agent.clone().unwrap_or_else(|| "/agent/root".into())
    }

    pub fn state_text(&self) -> String {
        match &self.link {
            Link::Attaching => "attaching".into(),
            Link::Lost(_) => "disconnected".into(),
            Link::Live if !self.snap.requests.is_empty() => "needs you".into(),
            Link::Live => self.snap.activity.label().into(),
        }
    }

    pub fn attach_command(&self) -> String {
        attach_command(&self.candidate.runtime_dir, &self.agent_path())
    }
}

/// One pending decision with enough identity to route the answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attention {
    pub key: Key,
    pub instance_label: String,
    pub source: String,
    pub request: PendingRequest,
}

#[derive(Clone, Copy)]
pub struct Store {
    pub candidates: Signal<Vec<Candidate>>,
    pub instances: Signal<Vec<Instance>>,
    pub focus: Signal<Option<Key>>,
    pub draft: Signal<String>,
    pub answer_draft: Signal<String>,
    pub xray_open: Signal<bool>,
    pub palette_open: Signal<bool>,
    pub palette_query: Signal<String>,
    pub toast: Signal<Option<(String, bool)>>,
    /// Progressive disclosure: Action receipts and request evidence.
    pub actions_open: Signal<bool>,
    pub details_open: Signal<Option<String>>,
    bridge: Stored<Option<Bridge>>,
}

impl Store {
    pub fn new() -> Self {
        Self {
            candidates: signal(Vec::new()),
            instances: signal(Vec::new()),
            focus: signal(None),
            draft: signal(String::new()),
            answer_draft: signal(String::new()),
            xray_open: signal(false),
            palette_open: signal(false),
            palette_query: signal(String::new()),
            toast: signal(None),
            actions_open: signal(false),
            details_open: signal(None),
            bridge: stored(None),
        }
    }

    /// Start the aP worker and pump its updates on the engine thread. Detached
    /// from any view owner so re-renders never cancel the stream.
    pub fn start(self) {
        let (bridge, mut updates) = Bridge::start();
        self.bridge.replace(Some(bridge));
        Owner::detached().run(move || {
            drop(spawn(async move {
                while let Some(update) = updates.recv().await {
                    self.apply(update);
                }
            }));
        });
        self.scan();
    }

    fn send(&self, intent: Intent) {
        self.bridge.with(|bridge| {
            if let Some(bridge) = bridge {
                bridge.send(intent);
            }
        });
    }

    /// List running instances; listing never attaches.
    pub fn scan(&self) {
        let attached: Vec<String> = self
            .instances
            .with_untracked(|list| list.iter().map(|i| i.key().to_string()).collect());
        let found = discover(&search_roots())
            .into_iter()
            .filter(|c| !attached.contains(&c.status.boot_id))
            .collect::<Vec<_>>();
        let note = match found.len() {
            0 => "No other running alan found".to_string(),
            1 => "1 running alan available".to_string(),
            n => format!("{n} running alan available"),
        };
        self.candidates.set(found);
        self.toast.set(Some((note, true)));
    }

    pub fn attach(&self, candidate: Candidate) {
        let key = candidate.status.boot_id.clone();
        self.candidates
            .update(|list| list.retain(|c| c.status.boot_id != key));
        self.instances.update(|list| {
            if !list.iter().any(|i| i.key() == key) {
                list.push(Instance {
                    candidate: candidate.clone(),
                    agent: None,
                    link: Link::Attaching,
                    snap: Snapshot::default(),
                    live: String::new(),
                });
            }
        });
        self.focus.set(Some(key));
        self.send(Intent::Attach(candidate));
    }

    pub fn reattach(&self, key: &str) {
        let candidate = self.instances.with_untracked(|l| {
            l.iter()
                .find(|i| i.key() == key)
                .map(|i| i.candidate.clone())
        });
        if let Some(candidate) = candidate {
            self.send(Intent::Attach(candidate));
        }
    }

    /// Detach the view only; the instance keeps running in its terminal.
    pub fn detach(&self, key: &str) {
        self.send(Intent::Detach(key.to_string()));
        self.instances
            .update(|list| list.retain(|i| i.key() != key));
        if self.focus.get_untracked().as_deref() == Some(key) {
            let next = self
                .instances
                .with_untracked(|l| l.first().map(|i| i.key().to_string()));
            self.focus.set(next);
        }
        self.scan();
    }

    pub fn focused(&self) -> Option<Instance> {
        let key = self.focus.get()?;
        self.instances
            .with(|list| list.iter().find(|i| i.key() == key).cloned())
    }

    pub fn submit(&self, steer: bool) {
        let body = self.draft.get_untracked();
        if body.trim().is_empty() {
            return;
        }
        let Some(key) = self.focus.get_untracked() else {
            self.toast
                .set(Some(("Attach an instance before sending".into(), false)));
            return;
        };
        self.send(Intent::Submit { key, body, steer });
        self.draft.set(String::new());
    }

    pub fn respond(&self, attention: &Attention, answer: &str) {
        self.send(Intent::Respond {
            key: attention.key.clone(),
            request_id: attention.request.id.clone(),
            bytes: attention.request.response_bytes(answer),
        });
        self.answer_draft.set(String::new());
    }

    pub fn interrupt(&self) {
        if let Some(key) = self.focus.get_untracked() {
            self.send(Intent::Interrupt(key));
        }
    }

    pub fn copy_attach(&self) {
        if let Some(instance) = self.focused() {
            drop(set_clipboard(instance.attach_command()));
            self.toast
                .set(Some(("Copied alan attach command".into(), true)));
        }
    }

    /// Pending decisions across attached instances, grouped by instance.
    pub fn attention(&self) -> Vec<Attention> {
        self.instances.with(|list| collect_attention(list))
    }

    fn apply(&self, update: Update) {
        match update {
            Update::Attaching(key) => self.edit(&key, |i| i.link = Link::Attaching),
            Update::Live { key, agent } => self.edit(&key, |i| {
                i.link = Link::Live;
                i.agent = Some(agent);
            }),
            Update::Snapshot(key, snap) => self.edit(&key, |i| {
                if snap.messages != i.snap.messages || snap.activity != Activity::Running {
                    i.live.clear();
                }
                i.snap = *snap;
            }),
            Update::Output(key, text) => self.edit(&key, |i| i.live.push_str(&text)),
            Update::Lost { key, reason } => self.edit(&key, |i| i.link = Link::Lost(reason)),
            Update::Detached(_) => {}
            Update::Receipt { message, ok, .. } => self.toast.set(Some((message, ok))),
        }
    }

    fn edit(&self, key: &str, f: impl FnOnce(&mut Instance)) {
        self.instances.update(|list| {
            if let Some(instance) = list.iter_mut().find(|i| i.key() == key) {
                f(instance);
            }
        });
    }
}

pub fn collect_attention(list: &[Instance]) -> Vec<Attention> {
    let mut out = Vec::new();
    for instance in list.iter().filter(|i| i.link == Link::Live) {
        for request in &instance.snap.requests {
            out.push(Attention {
                key: instance.key().to_string(),
                instance_label: instance.label(),
                source: format!("{}/requests/{}", instance.agent_path(), request.id),
                request: request.clone(),
            });
        }
    }
    out
}

/// Short, single-line preview for rail rows and palette entries.
pub fn preview(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .replace('`', "");
    if line.chars().count() <= max {
        line
    } else {
        format!(
            "{}…",
            line.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::HostStatus;

    fn instance(boot: &str, link: Link, requests: usize) -> Instance {
        let mut snap = Snapshot::default();
        for n in 0..requests {
            snap.requests.push(PendingRequest::from_files(
                &format!("r{n}"),
                "confirmation",
                "Run tests",
                "{}",
            ));
        }
        Instance {
            candidate: Candidate {
                runtime_dir: "/tmp/alan-x".into(),
                status: HostStatus {
                    version: 2,
                    local_attachment_protocol_version: 4,
                    boot_id: boot.into(),
                    pid: 1,
                    readiness: "ready".into(),
                    socket: "/tmp/alan-x/Alan OS/namespace.ap.sock".into(),
                },
            },
            agent: Some("/agent/7".into()),
            link,
            snap,
            live: String::new(),
        }
    }

    #[test]
    fn attention_spans_live_instances_only_with_routable_sources() {
        let list = vec![
            instance("aaaaaaaa-1", Link::Live, 2),
            instance("bbbbbbbb-2", Link::Lost("gone".into()), 1),
        ];
        let attention = collect_attention(&list);
        assert_eq!(attention.len(), 2);
        assert_eq!(attention[1].source, "/agent/7/requests/r1");
        assert_eq!(attention[0].instance_label, "alan · aaaaaaaa");
        assert_eq!(list[0].state_text(), "needs you");
        assert_eq!(list[1].state_text(), "disconnected");
    }

    #[test]
    fn preview_is_single_line_and_bounded() {
        assert_eq!(preview("\n  hello world\nmore", 20), "hello world");
        assert_eq!(preview("abcdefgh", 5), "abcd…");
    }
}
