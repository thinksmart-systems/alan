//! One boot's activity, independent of window visibility and selected Agent.

use crate::model::Activity;
use crate::state::{Instance, Link, Store};
use alan_agent_protocol::UiQueueSnapshot;

#[derive(Default)]
pub(crate) struct Work {
    pub running: usize,
    pub waiting: usize,
    pub partial: bool,
}

impl Work {
    fn observe(
        &mut self,
        state: Activity,
        queue: &UiQueueSnapshot,
        requests: bool,
        complete: bool,
    ) {
        self.partial |= !complete
            || !queue.known
            || state == Activity::Unknown
            || !queue.uncertain_submission_ids.is_empty();
        if state == Activity::Running
            || (state == Activity::Idle
                && !queue.active_submission_ids.is_empty()
                && !requests
                && !queue.paused)
        {
            self.running += 1;
        } else if requests
            || state == Activity::Paused
            || queue.paused
            || queue.deferred
            || !queue.pending_submission_ids.is_empty()
        {
            self.waiting += 1;
        }
    }

    fn needs_confirmation(&self) -> bool {
        self.partial || self.running + self.waiting > 0
    }

    pub fn summary(&self) -> String {
        let mut text = format!("{} running", self.running);
        if self.waiting > 0 {
            text.push_str(&format!(" · {} waiting", self.waiting));
        }
        if self.partial {
            text.push_str(" · status incomplete");
        }
        text
    }

    pub fn total(instances: &[Instance]) -> Self {
        let mut total = Self::default();
        for instance in instances {
            let work = instance.work();
            total.running += work.running;
            total.waiting += work.waiting;
            total.partial |= work.partial;
        }
        total
    }
}

impl Instance {
    pub(crate) fn work(&self) -> Work {
        let snap = &self.snap;
        let mut work = Work::default();
        if self.link != Link::Live || !self.snap_current() {
            work.partial = true;
            return work;
        }
        // A missed heartbeat is tolerable. A stalled reader cannot establish idle.
        let fresh = |t: Option<std::time::Instant>| {
            t.is_some_and(|t| t.elapsed() <= crate::worker::HEARTBEAT * 3)
        };
        work.partial = self.writes.iter().any(|w| !w.admitted)
            || !snap.census_complete
            || !fresh(snap.observed)
            || !fresh(snap.peers_observed)
            || snap.processes.len() != snap.peers.len() + 1
            || !snap.processes.iter().all(|p| {
                p.agent_path == snap.agent
                    || snap.peers.iter().any(|peer| peer.path == p.agent_path)
            });
        work.observe(
            snap.activity,
            &snap.queue,
            !snap.requests.is_empty(),
            snap.requests_complete,
        );
        for peer in &snap.peers {
            work.observe(
                peer.activity,
                &peer.queue,
                !peer.requests.is_empty(),
                peer.requests_complete,
            );
        }
        work
    }
}

impl Store {
    pub(crate) fn request_stop(&self, key: &str) {
        if self.quitting.get_untracked() {
            return;
        }
        if self.confirm_quit.get_untracked() {
            return;
        }
        let work = self.instances.with_untracked(|list| {
            list.iter()
                .find(|i| i.managed && i.key() == key)
                .map(Instance::work)
        });
        let Some(work) = work else { return };
        if work.needs_confirmation() {
            self.stop_target.set(Some(key.to_owned()));
            self.confirm_quit.set(true);
        } else {
            self.detach(key);
        }
    }

    pub fn request_quit(&self) {
        if self.quitting.get_untracked() {
            return;
        }
        if self.confirm_quit.get_untracked() {
            if self.stop_target.get_untracked().is_some() {
                nsh_core::element::desktop::cancel_quit_request();
            }
            return;
        }
        self.stop_target.set(None);
        if !self
            .waking_projects
            .with_untracked(std::collections::HashSet::is_empty)
            || self.instances.with_untracked(|list| {
                list.iter()
                    .any(|i| i.managed && i.work().needs_confirmation())
            })
        {
            self.confirm_quit.set(true);
        } else {
            self.quit_now();
        }
    }

    pub(crate) fn stop_summary(&self) -> String {
        let target = self.stop_target.get();
        self.instances.with(|list| {
            let mut affected: Vec<_> = list.iter()
                .filter(|i| i.managed && target.as_ref().is_none_or(|key| key == i.key()))
                .map(|i| (i, i.work()))
                .collect();
            affected.sort_by_key(|(_, work)| !work.needs_confirmation());
            let mut rows: Vec<_> = affected.iter().take(4).map(|(i, work)| {
                format!("{} · {} · {}", i.label(), i.candidate.short_id(), work.summary())
            }).collect();
            if affected.len() > 4 {
                rows.push(format!("+ {} more hosts", affected.len() - 4));
            }
            let launching = self.waking_projects.with(std::collections::HashSet::len);
            if target.is_none() && launching != 0 {
                rows.push(format!("{launching} starting"));
            }
            rows.push("Alan will request a checkpoint and stop. Pending inputs may be lost. Terminal sessions keep running.".into());
            rows.join("\n")
        })
    }

    pub(crate) fn cancel_shutdown(&self) {
        self.confirm_quit.set(false);
        if self.stop_target.get_untracked().is_none() {
            nsh_core::element::desktop::cancel_quit_request();
        }
        self.stop_target.set(None);
    }

    pub(crate) fn confirm_shutdown(&self) {
        if !self.confirm_quit.get_untracked() {
            return;
        }
        if let Some(key) = self.stop_target.get_untracked() {
            self.confirm_quit.set(false);
            self.stop_target.set(None);
            if self
                .instances
                .with_untracked(|list| list.iter().any(|i| i.managed && i.key() == key))
            {
                self.detach(&key);
            }
        } else {
            self.quit_now();
        }
    }
}
