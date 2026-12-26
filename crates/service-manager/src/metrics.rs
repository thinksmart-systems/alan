//! Boot-local telemetry. A login sees this Boot, a Root its family, and a
//! delegated child only itself. Never filter a shared byte stream after open.
use alan_agent_engine::runtime::metrics::Observation;
use alan_ap::{InProcessTransport, Stream};
use alan_kernel::{Access, LiveNamespace, Resolved};
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

mod actor;
mod measure;
pub(crate) mod runtime_health;
use measure::Row;

pub(crate) const PATH: &str = "/mnt/metrics";
const MAX_ROWS: usize = 256;
const MAX_EVENTS: u64 = 256 * 1024;

#[derive(Default)]
struct State {
    closed: bool,
    rows: Vec<Row>,
    seq: u64,
    evicted: u64,
    events: Stream,
    epoch: u64,
}

impl State {
    fn record(&mut self, pid: u64, update: Update) {
        if self.closed {
            return;
        }
        let kind = match update {
            Update::Start(row) => {
                if self.rows.len() >= MAX_ROWS {
                    self.evicted += 1;
                    if let Some(i) = self.rows.iter().position(|r| !r.active) {
                        self.rows.remove(i);
                    } else {
                        self.publish(json!({"kind": "capacity", "partial": true}));
                        return;
                    }
                }
                self.rows.push(row);
                "start"
            }
            change => {
                let Some(row) = self.rows.iter_mut().find(|r| r.pid == pid && r.active) else {
                    return;
                };
                match change {
                    Update::Finish => {
                        row.finish();
                        "exit"
                    }
                    Update::Observe(observation) => row.apply(observation),
                    Update::Start(_) => unreachable!(),
                }
            }
        };
        let Some(row) = self.rows.iter().find(|r| r.pid == pid) else {
            return;
        };
        self.publish(json!({"kind": kind, "workstream": row.snapshot()}));
    }

    fn publish(&mut self, mut event: serde_json::Value) {
        if self.events.len_sync() >= MAX_EVENTS {
            self.events.append_sync(b"{\"reopen\":true}\n");
            self.events = Stream::new();
            self.epoch += 1;
        }
        self.seq += 1;
        event["seq"] = json!(self.seq);
        self.events.append_sync(format!("{event}\n").as_bytes());
    }
}

#[derive(Clone)]
enum Update {
    Start(Row),
    Observe(Observation),
    Finish,
}

#[derive(Default, Clone)]
struct Scope(Arc<Mutex<State>>);

impl Scope {
    fn open(&self) -> Result<std::sync::MutexGuard<'_, State>, alan_ap::ErrorCode> {
        let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return Err(alan_ap::ErrorCode::NoAccess);
        }
        Ok(state)
    }

    fn close(&self) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        state.events.append_sync(b"{\"closed\":true}\n");
    }

    fn transport(&self) -> InProcessTransport {
        let actor = actor::MetricsFileServer::new(self.clone());
        let (proxy, _) = alan_ap::ActorFileServer::spawn(actor, 64);
        InProcessTransport::new(Arc::new(proxy))
    }
}

struct Member {
    family: Scope,
    mount: Option<InProcessTransport>,
}

type Members = Arc<Mutex<HashMap<u64, Member>>>;

#[derive(Default)]
pub(crate) struct Hub {
    boot: Scope,
    members: Members,
}

/// Logical summary of one tracked Agent Process / Workstream row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkstreamMetricSummary {
    pub pid: u64,
    pub parent_pid: Option<u64>,
    pub name: Option<String>,
    pub state: String,
    pub active: bool,
}

impl Hub {
    pub fn client(&self) -> InProcessTransport {
        self.boot.transport()
    }

    pub(crate) fn workstream_snapshots(&self) -> Vec<WorkstreamMetricSummary> {
        let state = self.boot.0.lock().unwrap_or_else(|e| e.into_inner());
        state
            .rows
            .iter()
            .map(|row| {
                let state_str = if row.active {
                    serde_json::to_value(row.state)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_else(|| "idle".to_string())
                } else {
                    "exited".to_string()
                };
                WorkstreamMetricSummary {
                    pid: row.pid,
                    parent_pid: row.parent_pid,
                    name: row.name.clone(),
                    state: state_str,
                    active: row.active,
                }
            })
            .collect()
    }

    pub fn owns(&self, parent: u64, mount: &Resolved) -> bool {
        mount.access == Access::ReadOnly
            && self
                .members
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&parent)
                .and_then(|m| m.mount.as_ref())
                .is_some_and(|t| mount.is_backed_by(t))
    }

    pub fn start(
        &self,
        pid: u64,
        parent: Option<u64>,
        name: Option<&str>,
        ns: &LiveNamespace,
    ) -> Process {
        let family = parent
            .and_then(|pid| {
                self.members
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&pid)
                    .map(|m| m.family.clone())
            })
            .unwrap_or_default();
        let mut scopes = vec![self.boot.clone(), family.clone()];
        let scope = if parent.is_none() {
            Some(family.clone())
        } else if !ns.snapshot().union_at(PATH).is_empty() {
            scopes.push(Scope::default());
            scopes.last().cloned()
        } else {
            None
        };
        let mount = scope.as_ref().map(Scope::transport);
        if let Some(t) = &mount {
            ns.replace_mount(PATH, t.clone(), Access::ReadOnly);
        }
        self.members
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pid, Member { family, mount });
        let process = Process {
            pid,
            scopes,
            members: self.members.clone(),
            owned: scope,
        };
        let name = name.filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        });
        process.emit(Update::Start(Row::new(
            pid,
            parent,
            name.map(str::to_owned),
        )));
        process
    }
}

pub(crate) struct Process {
    owned: Option<Scope>,
    pid: u64,
    scopes: Vec<Scope>,
    members: Members,
}

impl Process {
    fn emit(&self, update: Update) {
        for scope in &self.scopes {
            scope
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record(self.pid, update.clone());
        }
    }

    pub fn sink(&self) -> impl Fn(Observation) + Send + Sync + 'static + use<> {
        let pid = self.pid;
        let scopes = self.scopes.clone();
        move |observation| {
            for scope in &scopes {
                scope
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .record(pid, Update::Observe(observation.clone()));
            }
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.members
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.pid);
        if let Some(owned) = &self.owned {
            owned.close();
        }
        self.emit(Update::Finish);
    }
}

#[cfg(test)]
mod tests;
