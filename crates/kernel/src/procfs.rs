//! `/proc` — the synthetic device that renders the process table as files
//! (§7.1) and creates processes via clone-via-open (§7.1a).
//!
//! `/proc` is the single source of truth for processes; any `/agent`-style view
//! is derived from it. Its tree is:
//!
//! ```text
//! /proc
//!   clone                 # open → pending pid; write exec spec; clunk → start
//!   self/                 # current Process view; namespace qid versions live authority
//!   <pid>/
//!     status              # "running" | "exited"
//!     isolation           # last command report from the runner, or empty
//!     parent              # parent pid, or "" for none
//!     credentials         # uname
//!     exit                # exit code once exited, else ""
//!     wait                # read-only exit stream (single terminal JSON line)
//!     ctl                 # write "interrupt"/"cancel" (generic process control)
//!     io/input            # the process's input stream
//!     io/output           # the process's output stream
//!     io/events           # IO-scoped input/output event stream
//! ```
//!
//! Process creation is pure aP: opening `clone` allocates a fid-private pending
//! pid (not yet in the public listing), the caller writes the exec-spec document
//! and `clunk`s to commit (commit-on-clunk; a malformed spec is rejected at
//! clunk and the pending slot is discarded, leaking nothing).
//!
//! v1 limitation (ADR-0024 R1): the kernel runs in one address space. A `/proc`
//! view can now carry its spawner's parent, credentials, and namespace into
//! `clone`, but the R1 capability boundary is still convention-enforced by
//! namespace resolution in-process rather than hard OS isolation.

mod file_server;
mod observation;

use observation::{Observations, Receipt, delivered};

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::task::JoinHandle;

use alan_ap::{ErrorCode, Fid, InProcessTransport, Offset, OpenMode, ProcessEvent, Stream};
use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::{
    Access, Credentials, ExecSpec, ExitReason, LiveNamespace, Namespace, Pid, ProcessExit,
    ProcessTable, ProcessWaitRecord, Status,
};

/// One committed process invocation handed to user-space execution.
#[derive(Clone)]
pub struct ProcessInvocation {
    pub pid: Pid,
    pub parent: Option<Pid>,
    pub credentials: Credentials,
    pub namespace: Namespace,
    pub exec: ExecSpec,
}

/// The terminal result produced by a user-space process runner.
pub struct ProcessOutcome {
    /// Optional opaque isolation evidence supplied by the trusted runner.
    pub isolation: Option<Vec<u8>>,
    pub output: Vec<u8>,
    pub exit_code: i32,
}

impl ProcessOutcome {
    pub fn exited(exit_code: i32, output: impl Into<Vec<u8>>) -> Self {
        Self {
            output: output.into(),
            isolation: None,
            exit_code,
        }
    }
}

/// User-space execution hook for a committed process.
///
/// The kernel still only owns `/proc`, namespace state, process status, and the
/// process output stream. The runner supplies the executable semantics layered
/// above the substrate.
#[async_trait]
pub trait ProcessRunner: Send + Sync + 'static {
    async fn run(&self, invocation: ProcessInvocation) -> ProcessOutcome;
}

/// What a fid in `/proc` points at.
#[derive(Clone)]
enum Node {
    Root,
    Clone,
    SelfProc(Pid),
    SelfNamespace,
    Proc(Pid),
    Status(Pid),
    Isolation(Pid),
    Parent(Pid),
    Credentials(Pid),
    Exit(Pid),
    Wait(Pid),
    Ctl(Pid),
    IoDir(Pid),
    Input(Pid),
    Output(Pid),
    IoEvents(Pid),
    NamespaceInfo(Pid),
    Descriptors(Pid),
}

struct ProcFid {
    node: Node,
    /// The mode this fid was opened with (None until opened). Write surfaces
    /// require write intent, so a read-only mount/open cannot spawn or cancel.
    mode: Option<OpenMode>,
    /// For a fid that opened `clone`: the pending pid awaiting its exec spec.
    clone_pid: Option<Pid>,
    /// Buffered exec-spec document for a `clone` fid (commit-on-clunk).
    write_buf: Vec<u8>,
    /// Whether this fid received a write, including an intentional empty input.
    wrote: bool,
    /// Whether a buffered write failed; failed documents must never commit on clunk.
    write_failed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ProcFidKey {
    view_id: u64,
    fid: Fid,
}

impl ProcFid {
    fn at(node: Node) -> Self {
        Self {
            node,
            mode: None,
            clone_pid: None,
            write_buf: Vec::new(),
            wrote: false,
            write_failed: false,
        }
    }

    fn buffer_write(
        &mut self,
        offset: Offset,
        data: &[u8],
        limit: usize,
    ) -> Result<u32, ErrorCode> {
        let Some(start) = usize::try_from(offset).ok() else {
            self.write_failed = true;
            return Err(ErrorCode::BadRequest);
        };
        let Some(end) = start.checked_add(data.len()) else {
            self.write_failed = true;
            return Err(ErrorCode::BadRequest);
        };
        if end > limit {
            self.write_failed = true;
            return Err(ErrorCode::BadRequest);
        }
        if self.write_buf.len() < end {
            self.write_buf.resize(end, 0);
        }
        self.write_buf[start..end].copy_from_slice(data);
        self.wrote = true;
        Ok(data.len() as u32)
    }
}

const CHILD_PID_PLACEHOLDER: &str = "<child-pid>";
/// Retain full IO for recent exits and open fids. Older results remain
/// addressable by PID for wait, exit, status, parent and isolation evidence.
const RECENT_EXITS: usize = 128;
static NEXT_PROCFS_VIEW_ID: AtomicU64 = AtomicU64::new(1);

struct State {
    table: ProcessTable,
    recent_exits: VecDeque<Pid>,
    fids: HashMap<ProcFidKey, ProcFid>,
    live_namespaces: HashMap<Pid, LiveNamespace>,
    /// Generic IO streams per committed process. The kernel owns the files; user
    /// space supplies the execution semantics layered above them.
    inputs: HashMap<Pid, Stream>,
    outputs: HashMap<Pid, Stream>,
    io_events: HashMap<Pid, Stream>,
    wait_streams: HashMap<Pid, Stream>,
    observations: HashMap<Pid, Observations>,
    runner_tasks: HashMap<Pid, JoinHandle<()>>,
}

#[derive(Default)]
struct Exits {
    records: Vec<ProcessExit>,
    tasks: Vec<JoinHandle<()>>,
    receipts: Vec<Receipt>,
}

impl Exits {
    async fn finish(self) -> Vec<ProcessExit> {
        for task in self.tasks {
            task.abort();
        }
        for receipt in self.receipts {
            delivered(receipt).await;
        }
        self.records
    }
}

impl State {
    fn apply_exit_locked(
        &mut self,
        pid: Pid,
        exit_code: i32,
        reason: ExitReason,
        abort_origin_task: bool,
    ) -> Exits {
        let records = self.table.exit_with_reason(pid, exit_code, reason);
        self.collect_exits(records, (!abort_origin_task).then_some(pid))
    }

    fn collect_exits(&mut self, records: Vec<ProcessExit>, origin: Option<Pid>) -> Exits {
        let mut exits = Exits {
            records,
            ..Default::default()
        };
        for exit in &exits.records {
            if let Some(task) = self.runner_tasks.remove(&exit.pid)
                && Some(exit.pid) != origin
            {
                exits.tasks.push(task);
            }
            exits.receipts.push(self.seal_process(*exit));
        }
        exits
    }

    fn seal_process(&mut self, exit: ProcessExit) -> Receipt {
        let pid = exit.pid;
        if let Some(wait) = self.wait_streams.get(&pid) {
            wait.append_sync(&ProcessWaitRecord::from_exit(exit).to_json_line());
            wait.finish();
        }
        for feeds in [&self.inputs, &self.outputs, &self.io_events] {
            if let Some(stream) = feeds.get(&pid) {
                stream.finish();
            }
        }
        let live = self.live_namespaces.remove(&pid).map(|ns| ns.describe());
        self.table.release_mounts(pid, live);
        let receipt = self.observations.entry(pid).or_default().finish();
        self.recent_exits.push_back(pid);
        if self.recent_exits.len() > RECENT_EXITS
            && let Some(oldest) = self.recent_exits.pop_front()
        {
            self.retire_if_unused(oldest);
        }
        receipt
    }

    fn retire_if_unused(&mut self, pid: Pid) {
        if self
            .table
            .get(pid)
            .is_none_or(|p| p.status != Status::Exited)
            || self.recent_exits.contains(&pid)
            || self.fids.values().any(|f| f.node.pid() == Some(pid))
        {
            return;
        }
        self.table.retire(pid);
        self.inputs.remove(&pid);
        self.outputs.remove(&pid);
        self.io_events.remove(&pid);
        self.wait_streams.remove(&pid);
        self.observations.remove(&pid);
    }

    // The Process state lock is the linearization point for IO, subscription
    // replay and termination. Never wait for an observer while holding it.
    fn commit_io(
        &mut self,
        pid: Pid,
        event: ProcessEvent,
        bytes: &[u8],
        runner: bool,
    ) -> Result<Receipt, ErrorCode> {
        if self
            .table
            .get(pid)
            .is_none_or(|p| p.status == Status::Exited)
        {
            return Err(ErrorCode::NotFound);
        }
        let log = self.observations.get_mut(&pid).ok_or(ErrorCode::NotFound)?;
        if !runner {
            log.check_capacity()?;
        }
        let (stream, kind, count) = match event {
            ProcessEvent::Input { count } => (self.inputs.get(&pid), "input", count),
            ProcessEvent::Output { count } => (self.outputs.get(&pid), "output", count),
            ProcessEvent::Status { .. } => return Err(ErrorCode::BadRequest),
        };
        let events = self.io_events.get(&pid).ok_or(ErrorCode::NotFound)?;
        stream.ok_or(ErrorCode::NotFound)?.append_sync(bytes);
        append_io_event_sync(events, kind, count);
        Ok(log.publish(event))
    }
}

#[derive(Clone)]
struct SpawnContext {
    parent: Option<Pid>,
    namespace: NamespaceSource,
    credentials: Credentials,
}

#[derive(Clone)]
enum NamespaceSource {
    Snapshot(Namespace),
    Live(LiveNamespace),
    // A rebound spawner inherits the two mount rights, never an Arc to
    // its ancestor's /proc server (which itself held an older snapshot).
    Rebound {
        base: Namespace,
        access: [Option<Access>; 2],
    },
}

const PROC_MOUNTS: [&str; 2] = ["/proc", "/proc/clone"];

impl NamespaceSource {
    fn describe(&self) -> Vec<(String, Access)> {
        let mut mounts = self.snapshot_with_generation().0.describe();
        if let Self::Rebound { access, .. } = self {
            for (path, rights) in PROC_MOUNTS.into_iter().zip(*access) {
                if let Some(rights) = rights {
                    mounts.push((path.to_owned(), rights));
                }
            }
        }
        mounts
    }

    fn snapshot_with_generation(&self) -> (Namespace, u32) {
        match self {
            Self::Snapshot(namespace)
            | Self::Rebound {
                base: namespace, ..
            } => (namespace.clone(), 0),
            Self::Live(namespace) => namespace.snapshot_with_generation(),
        }
    }

    fn generation(&self) -> u32 {
        match self {
            Self::Snapshot(_) | Self::Rebound { .. } => 0,
            Self::Live(namespace) => namespace.generation(),
        }
    }

    fn child_with_path_substitution(&self, placeholder: &str, pid: &str) -> (Namespace, u32) {
        let (namespace, generation) = self.snapshot_with_generation();
        (
            namespace.child_with_path_substitution(placeholder, pid),
            generation,
        )
    }
}

/// The `/proc` file server.
#[derive(Clone)]
pub struct ProcFs {
    state: Arc<Mutex<State>>,
    view_id: u64,
    root_node: Node,
    spawn_context: SpawnContext,
    runner: Option<Arc<dyn ProcessRunner>>,
}

/// Point-in-time observation of the files owned by one Process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessFileSnapshot {
    pub status: Status,
    pub exit_code: Option<i32>,
    pub output: Vec<u8>,
    pub output_offset: u64,
    pub io_events_offset: u64,
}

impl Default for ProcFs {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcFs {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                table: ProcessTable::new(),
                recent_exits: VecDeque::new(),
                fids: HashMap::new(),
                live_namespaces: HashMap::new(),
                inputs: HashMap::new(),
                outputs: HashMap::new(),
                io_events: HashMap::new(),
                wait_streams: HashMap::new(),
                observations: HashMap::new(),
                runner_tasks: HashMap::new(),
            })),
            view_id: next_view_id(),
            root_node: Node::Root,
            spawn_context: SpawnContext {
                parent: None,
                namespace: NamespaceSource::Snapshot(Namespace::new()),
                credentials: Credentials::system(),
            },
            runner: None,
        }
    }

    /// Attach the user-space runner that will execute committed processes for
    /// this `/proc` view and any spawner views cloned from it.
    pub fn with_runner(mut self, runner: Arc<dyn ProcessRunner>) -> Self {
        self.runner = Some(runner);
        self
    }

    /// Create a `/proc` view over the same process table with the spawn context
    /// of a particular process. Opening `clone` through this view starts child
    /// processes with the given parent, credentials, and a child copy of the
    /// given namespace.
    pub fn for_spawner(
        &self,
        parent: Option<Pid>,
        namespace: Namespace,
        credentials: Credentials,
    ) -> Self {
        Self {
            state: self.state.clone(),
            view_id: next_view_id(),
            root_node: Node::Root,
            spawn_context: SpawnContext {
                parent,
                namespace: NamespaceSource::Snapshot(namespace),
                credentials,
            },
            runner: self.runner.clone(),
        }
    }

    /// Create a `/proc` view whose spawner inherits from a live namespace handle.
    /// Children snapshot the handle at clone time, so grants approved before spawn
    /// are visible without making every child share later mutations by default.
    pub fn for_live_spawner(
        &self,
        parent: Option<Pid>,
        namespace: LiveNamespace,
        credentials: Credentials,
    ) -> Self {
        Self {
            state: self.state.clone(),
            view_id: next_view_id(),
            root_node: Node::Root,
            spawn_context: SpawnContext {
                parent,
                namespace: NamespaceSource::Live(namespace),
                credentials,
            },
            runner: self.runner.clone(),
        }
    }

    /// Create a view whose root is the `clone` file for a delegated
    /// `/proc/clone` mount.
    pub fn clone_file_for_spawner(
        &self,
        parent: Option<Pid>,
        namespace: Namespace,
        credentials: Credentials,
    ) -> Self {
        let mut view = self.for_spawner(parent, namespace, credentials);
        view.root_node = Node::Clone;
        view
    }

    /// Bind a committed process's namespace description to a live namespace
    /// handle. This is used for long-lived root processes whose namespace can gain
    /// approved mounts after the process has started.
    pub async fn bind_live_namespace(&self, pid: Pid, namespace: LiveNamespace) {
        let mut state = self.state.lock().await;
        if state
            .table
            .get(pid)
            .is_some_and(|p| p.status == Status::Running)
        {
            namespace.mark_authority_bound();
            state.live_namespaces.insert(pid, namespace);
            state.table.bump_generation(pid);
        }
    }

    /// Look up the bound [`LiveNamespace`] for a live process, if one exists.
    pub async fn live_namespace(&self, pid: Pid) -> Option<LiveNamespace> {
        let state = self.state.lock().await;
        state.table.get(pid)?;
        state.live_namespaces.get(&pid).cloned()
    }

    /// Record the terminal result reported by the user-space host for a
    /// committed process.
    ///
    /// This is distinct from writing `cancel` or `interrupt` to `ctl`: those
    /// are control requests and therefore terminate a live process with the
    /// conventional cancellation exit code. A host that observes its process
    /// complete normally must preserve the actual result instead.
    pub async fn record_exit(&self, pid: Pid, exit_code: i32) {
        self.finalize_exit(pid, exit_code, ExitReason::from_exit_code(exit_code), true)
            .await;
    }

    /// Terminate `root_pid` and all live transitive descendants regardless of
    /// `link_parent`, aborting their runner tasks and publishing terminal exit
    /// records on `/proc/<pid>/wait`.
    pub async fn terminate_lineage(&self, root_pid: Pid) -> Vec<ProcessExit> {
        let exits = {
            let mut state = self.state.lock().await;
            let records = state.table.cancel_lineage(root_pid);
            state.collect_exits(records, None)
        };
        exits.finish().await
    }

    async fn finalize_exit(
        &self,
        pid: Pid,
        exit_code: i32,
        reason: ExitReason,
        abort_origin_task: bool,
    ) {
        let exits =
            self.state
                .lock()
                .await
                .apply_exit_locked(pid, exit_code, reason, abort_origin_task);
        exits.finish().await;
    }

    /// Observe Process lifecycle and retained IO files without opening a live-edge reader.
    pub async fn observe_process_files(&self, pid: Pid) -> Option<ProcessFileSnapshot> {
        let (status, exit_code, output, io_events) = {
            let state = self.state.lock().await;
            let process = state.table.get(pid)?;
            (
                process.status,
                process.exit_code,
                state.outputs.get(&pid).cloned(),
                state.io_events.get(&pid).cloned(),
            )
        };
        let output_offset = match output.as_ref() {
            Some(stream) => stream.len().await,
            None => 0,
        };
        let output = match output {
            Some(stream) => {
                let mut bytes = Vec::new();
                let mut offset = 0;
                while offset < output_offset {
                    let chunk = stream
                        .read(offset, (output_offset - offset).min(u32::MAX as u64) as u32)
                        .await;
                    if chunk.is_empty() {
                        break;
                    }
                    offset += chunk.len() as u64;
                    bytes.extend(chunk);
                }
                bytes
            }
            None => Vec::new(),
        };
        let io_events_offset = match io_events {
            Some(stream) => stream.len().await,
            None => 0,
        };
        Some(ProcessFileSnapshot {
            status,
            exit_code,
            output,
            output_offset,
            io_events_offset,
        })
    }

    /// Observe Process lifecycle without waiting on retained IO work.
    /// Returns `None` when the table is busy or the PID is absent; neither is
    /// evidence of exit. Only an observed `Status::Exited` proves completion.
    pub fn try_observe_process_lifecycle(&self, pid: Pid) -> Option<(Status, Option<i32>)> {
        let state = self.state.try_lock().ok()?;
        if let Some(result) = state.table.retired(pid) {
            return Some((Status::Exited, Some(result.exit.exit_code)));
        }
        let process = state.table.get(pid)?;
        Some((process.status, process.exit_code))
    }

    fn child_namespace_for_spawn(&self, pid: Pid) -> (Namespace, u32) {
        let (mut child_namespace, generation) = self
            .spawn_context
            .namespace
            .child_with_path_substitution(CHILD_PID_PLACEHOLDER, &pid.as_u64().to_string());
        if let NamespaceSource::Rebound { access, .. } = &self.spawn_context.namespace {
            self.mount_proc_views(&mut child_namespace, pid, *access);
        } else {
            self.rebind_proc_spawners(&mut child_namespace, pid);
        }
        (child_namespace, generation)
    }

    fn rebind_proc_spawners(&self, namespace: &mut Namespace, pid: Pid) {
        let access = PROC_MOUNTS.map(|path| mount_access_at(namespace, path));
        for path in PROC_MOUNTS {
            namespace.unmount(path);
        }
        self.mount_proc_views(namespace, pid, access);
    }

    fn mount_proc_views(&self, namespace: &mut Namespace, pid: Pid, access: [Option<Access>; 2]) {
        if access == [None, None] {
            return;
        }
        let source = NamespaceSource::Rebound {
            base: namespace.clone(),
            access,
        };
        for (path, rights) in PROC_MOUNTS.into_iter().zip(access) {
            let Some(rights) = rights else { continue };
            let view = Self {
                view_id: next_view_id(),
                state: self.state.clone(),
                root_node: if path == "/proc" {
                    Node::Root
                } else {
                    Node::Clone
                },
                spawn_context: SpawnContext {
                    parent: Some(pid),
                    namespace: source.clone(),
                    credentials: self.spawn_context.credentials.clone(),
                },
                runner: self.runner.clone(),
            };
            namespace.mount(path, InProcessTransport::new(Arc::new(view)), rights);
        }
    }
}

fn mount_access_at(namespace: &Namespace, path: &str) -> Option<Access> {
    namespace
        .union_at(path)
        .last()
        .map(|resolved| resolved.access)
}

fn next_view_id() -> u64 {
    NEXT_PROCFS_VIEW_ID.fetch_add(1, Ordering::Relaxed)
}

fn parse_pid(name: &str) -> Option<Pid> {
    name.parse::<u64>().ok().map(Pid::new)
}

fn append_io_event_sync(events: &Stream, kind: &str, count: u32) {
    let record = format!("{kind}:{count}\n");
    events.append_sync(record.as_bytes());
}
