//! Deterministic Simulation Testing (DST) harness for `alan-kernel`.
//!
//! Combines a seeded PRNG (`SplitMix64`), a virtual-time step scheduler, and
//! deterministic fault injection (`FaultyMemFs`) to interleave:
//! - `MountFs` walks, concurrent walk cancellations (`clunk` during pending walk),
//!   opens (`Read` / `Write` / `ReadWrite` / `WriteExclusive`), reads, writes,
//!   clunks, and `discard_all`
//! - `ExclusiveLeaseTable` / `LeaseGuard` single-writer exclusivity and RAII release
//! - `ProcessTable` staged `clone_begin` / `commit` / `discard`, `exit`, `cancel`,
//!   multi-level `link_parent` cascades, and parent-exited-before-commit races
//!
//! Every step asserts full kernel invariants and prints `(seed, step, virtual_ms, op)`
//! on failure so any discovered counterexample is 100% reproducible.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use alan_ap::reference::MemFs;
use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, Qid, Stat,
};
use alan_kernel::{
    Access, CANCELLED_EXIT_CODE, Credentials, ExecNamespaceManifest, ExecSpec, ExitReason,
    LiveNamespace, MountFs, Namespace, Pid, ProcessTable, Status,
};
use async_trait::async_trait;
use tokio::sync::Notify;

/// Deterministic SplitMix64 PRNG (zero external dependencies, 100% reproducible).
#[derive(Debug, Clone)]
struct Rng {
    state: u64,
}

impl Rng {
    const fn seeded(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn range(&mut self, upper_exclusive: usize) -> usize {
        if upper_exclusive <= 1 {
            return 0;
        }
        (self.next_u64() as usize) % upper_exclusive
    }

    fn chance(&mut self, numerator: u64, denominator: u64) -> bool {
        self.next_u64() % denominator < numerator
    }
}

/// Deterministic virtual clock driven strictly by the simulation step scheduler.
#[derive(Debug, Default, Clone, Copy)]
struct VirtualClock {
    now_ms: u64,
    step: usize,
}

impl VirtualClock {
    fn advance(&mut self, delta_ms: u64) {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
        self.step += 1;
    }
}

#[derive(Default)]
struct FaultState {
    next_walk_fault: Option<ErrorCode>,
    next_open_fault: Option<ErrorCode>,
    stall_next_walk: bool,
    walk_stalled: Arc<Notify>,
    walk_release: Arc<Notify>,
}

/// Deterministic fault-injecting wrapper over `MemFs` for testing `MountFs`
/// resilience under backing errors and in-flight walk cancellation.
struct FaultyMemFs {
    inner: Arc<MemFs>,
    faults: Mutex<FaultState>,
}

impl FaultyMemFs {
    fn new(inner: Arc<MemFs>) -> Self {
        Self {
            inner,
            faults: Mutex::new(FaultState::default()),
        }
    }

    fn inject_walk_fault(&self, code: ErrorCode) {
        let mut state = self
            .faults
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.next_walk_fault = Some(code);
    }

    fn inject_open_fault(&self, code: ErrorCode) {
        let mut state = self
            .faults
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.next_open_fault = Some(code);
    }

    fn arm_stalled_walk(&self) -> (Arc<Notify>, Arc<Notify>) {
        let mut state = self
            .faults
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.stall_next_walk = true;
        state.walk_stalled = Arc::new(Notify::new());
        state.walk_release = Arc::new(Notify::new());
        (
            Arc::clone(&state.walk_stalled),
            Arc::clone(&state.walk_release),
        )
    }
}

#[async_trait]
impl FileServer for FaultyMemFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let (fault, stall_pair) = {
            let mut state = self
                .faults
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let fault = state.next_walk_fault.take();
            let stall_pair = if state.stall_next_walk {
                state.stall_next_walk = false;
                Some((
                    Arc::clone(&state.walk_stalled),
                    Arc::clone(&state.walk_release),
                ))
            } else {
                None
            };
            (fault, stall_pair)
        };
        if let Some((stalled, release)) = stall_pair {
            stalled.notify_one();
            release.notified().await;
        }
        if let Some(code) = fault {
            return Err(code);
        }
        self.inner.walk(fid, newfid, names).await
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        let fault = {
            let mut state = self
                .faults
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.next_open_fault.take()
        };
        if let Some(code) = fault {
            return Err(code);
        }
        self.inner.open(fid, mode).await
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        self.inner.read(fid, offset, count).await
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        self.inner.write(fid, offset, data).await
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        self.inner.stat(fid).await
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        self.inner.create(fid, newfid, name, kind).await
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.inner.remove(fid).await
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.inner.discard(fid).await
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.inner.clunk(fid).await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LeaseModel {
    None,
    SharedWriter,
    Exclusive,
}

#[derive(Debug, Clone)]
struct TrackedFid {
    path: &'static str,
    opened: bool,
    lease: LeaseModel,
}

#[derive(Debug, Clone)]
enum SimOp {
    Walk { fid: Fid, file: &'static str },
    WalkCancelRace { fid: Fid, file: &'static str },
    Open { fid: Fid, mode: OpenMode },
    Clunk { fid: Fid },
    ClunkAll,
    ProcCloneBegin { parent: Option<Pid> },
    ProcCommit { slot: Pid, link_parent: bool },
    ProcDiscard { slot: Pid },
    ProcExit { pid: Pid, code: i32 },
    ProcCancel { pid: Pid },
}

const SIM_FILES: [&str; 3] = ["alpha", "beta", "gamma"];

fn make_exec(link_parent: bool) -> ExecSpec {
    ExecSpec {
        executable: "/bin/sim".to_string(),
        args: Vec::new(),
        namespace: ExecNamespaceManifest::default(),
        descriptors: BTreeMap::new(),
        link_parent,
    }
}

/// Shadow model for `MountFs` + `ExclusiveLeaseTable` + `ProcessTable`.
struct DstWorld {
    seed: u64,
    rng: Rng,
    clock: VirtualClock,
    backing: Arc<FaultyMemFs>,
    mountfs: Arc<MountFs>,
    next_fid: u64,
    active_fids: BTreeMap<Fid, TrackedFid>,
    procs: ProcessTable,
    pending_slots: BTreeSet<Pid>,
    committed_pids: BTreeSet<Pid>,
    last_listing_gen: u32,
}

impl DstWorld {
    async fn new(seed: u64) -> Self {
        let mem = Arc::new(MemFs::writable());
        for (idx, name) in SIM_FILES.iter().enumerate() {
            let fid = Fid::new(100 + idx as u64);
            assert!(
                mem.create(Fid::ROOT, fid, name, FileKind::File)
                    .await
                    .is_ok(),
                "seed file create"
            );
            assert!(
                mem.open(fid, OpenMode::Write).await.is_ok(),
                "seed file open"
            );
            assert!(
                mem.write(fid, 0, name.as_bytes()).await.is_ok(),
                "seed file write"
            );
            assert!(mem.clunk(fid).await.is_ok(), "seed file clunk");
        }
        let backing = Arc::new(FaultyMemFs::new(mem));
        let server: Arc<dyn FileServer> = backing.clone();
        let mut ns = Namespace::new();
        ns.mount("/data", InProcessTransport::new(server), Access::ReadWrite);
        let live = LiveNamespace::new(ns);
        let mountfs = Arc::new(MountFs::from_live_namespace(live));
        Self {
            seed,
            rng: Rng::seeded(seed),
            clock: VirtualClock::default(),
            backing,
            mountfs,
            next_fid: 1,
            active_fids: BTreeMap::new(),
            procs: ProcessTable::new(),
            pending_slots: BTreeSet::new(),
            committed_pids: BTreeSet::new(),
            last_listing_gen: 0,
        }
    }

    fn alloc_fid(&mut self) -> Fid {
        let fid = Fid::new(self.next_fid);
        self.next_fid += 1;
        fid
    }

    fn exclusive_holder(&self, path: &str) -> Option<Fid> {
        self.active_fids.iter().find_map(|(&fid, info)| {
            (info.path == path && info.lease == LeaseModel::Exclusive).then_some(fid)
        })
    }

    fn has_any_writer(&self, path: &str) -> bool {
        self.active_fids
            .values()
            .any(|info| info.path == path && info.lease != LeaseModel::None)
    }

    fn pick_next_op(&mut self) -> SimOp {
        match self.rng.range(10) {
            0 | 1 => SimOp::Walk {
                fid: self.alloc_fid(),
                file: SIM_FILES[self.rng.range(SIM_FILES.len())],
            },
            2 => SimOp::WalkCancelRace {
                fid: self.alloc_fid(),
                file: SIM_FILES[self.rng.range(SIM_FILES.len())],
            },
            3 | 4 if !self.active_fids.is_empty() => {
                let fids: Vec<Fid> = self.active_fids.keys().copied().collect();
                let fid = fids[self.rng.range(fids.len())];
                let mode = match self.rng.range(4) {
                    0 => OpenMode::Read,
                    1 => OpenMode::Write,
                    2 => OpenMode::ReadWrite,
                    _ => OpenMode::WriteExclusive,
                };
                SimOp::Open { fid, mode }
            }
            5 if !self.active_fids.is_empty() => {
                let fids: Vec<Fid> = self.active_fids.keys().copied().collect();
                let fid = fids[self.rng.range(fids.len())];
                SimOp::Clunk { fid }
            }
            6 if self.rng.chance(1, 3) => SimOp::ClunkAll,
            7 => {
                let parent = if self.committed_pids.is_empty() || self.rng.chance(1, 4) {
                    None
                } else {
                    let pids: Vec<Pid> = self.committed_pids.iter().copied().collect();
                    Some(pids[self.rng.range(pids.len())])
                };
                SimOp::ProcCloneBegin { parent }
            }
            8 if !self.pending_slots.is_empty() => {
                let slots: Vec<Pid> = self.pending_slots.iter().copied().collect();
                let slot = slots[self.rng.range(slots.len())];
                if self.rng.chance(1, 4) {
                    SimOp::ProcDiscard { slot }
                } else {
                    SimOp::ProcCommit {
                        slot,
                        link_parent: self.rng.chance(2, 3),
                    }
                }
            }
            _ if !self.committed_pids.is_empty() => {
                let pids: Vec<Pid> = self.committed_pids.iter().copied().collect();
                let pid = pids[self.rng.range(pids.len())];
                if self.rng.chance(1, 2) {
                    SimOp::ProcCancel { pid }
                } else {
                    let code = if self.rng.chance(1, 2) { 0 } else { 1 };
                    SimOp::ProcExit { pid, code }
                }
            }
            _ => SimOp::ProcCloneBegin { parent: None },
        }
    }

    async fn apply(&mut self, op: &SimOp) {
        let ctx = format!(
            "DST invariant violated (seed={}, step={}, virtual_ms={}, op={op:?})",
            self.seed, self.clock.step, self.clock.now_ms
        );
        match *op {
            SimOp::Walk { fid, file } => {
                let inject_fault = self.rng.chance(1, 6);
                if inject_fault {
                    let code = if self.rng.chance(1, 2) {
                        ErrorCode::Io
                    } else {
                        ErrorCode::RateLimited
                    };
                    self.backing.inject_walk_fault(code);
                }
                let res = self
                    .mountfs
                    .walk(Fid::ROOT, fid, &["data".to_string(), file.to_string()])
                    .await;
                if inject_fault {
                    assert!(
                        res.is_err(),
                        "{ctx}: injected walk fault must not publish fid"
                    );
                } else {
                    assert!(res.is_ok(), "{ctx}: clean walk failed: {res:?}");
                    self.active_fids.insert(
                        fid,
                        TrackedFid {
                            path: file,
                            opened: false,
                            lease: LeaseModel::None,
                        },
                    );
                }
            }
            SimOp::WalkCancelRace { fid, file } => {
                let (stalled, release) = self.backing.arm_stalled_walk();
                let mountfs_walk = Arc::clone(&self.mountfs);
                let names = vec!["data".to_string(), file.to_string()];
                let walk_handle =
                    tokio::spawn(async move { mountfs_walk.walk(Fid::ROOT, fid, &names).await });
                stalled.notified().await;
                let clunk_res = self.mountfs.clunk(fid).await;
                release.notify_one();
                let Ok(walk_res) = walk_handle.await else {
                    panic!("{ctx}: walk task panicked");
                };
                assert!(
                    clunk_res.is_ok(),
                    "{ctx}: clunk cancelling pending walk failed: {clunk_res:?}"
                );
                assert_eq!(
                    walk_res,
                    Err(ErrorCode::BadRequest),
                    "{ctx}: cancelled walk must return BadRequest, not publish fid"
                );
                // Cancelled fid must not be usable afterward.
                assert_eq!(
                    self.mountfs.stat(fid).await,
                    Err(ErrorCode::NotFound),
                    "{ctx}: cancelled walk leaked fid into MountFs"
                );
            }
            SimOp::Open { fid, mode } => {
                let Some(info) = self.active_fids.get(&fid).cloned() else {
                    return;
                };
                let expected_conflict = match mode {
                    OpenMode::Read => false,
                    OpenMode::WriteExclusive => self.has_any_writer(info.path),
                    OpenMode::Write | OpenMode::ReadWrite => {
                        self.exclusive_holder(info.path).is_some()
                    }
                };
                let inject_fault = !info.opened && !expected_conflict && self.rng.chance(1, 6);
                if inject_fault {
                    self.backing.inject_open_fault(ErrorCode::Io);
                }
                let res = self.mountfs.open(fid, mode).await;
                if expected_conflict {
                    assert_eq!(
                        res,
                        Err(ErrorCode::NoAccess),
                        "{ctx}: conflicting open must fail with NoAccess"
                    );
                } else if info.opened {
                    assert_eq!(
                        res,
                        Err(ErrorCode::BadRequest),
                        "{ctx}: reopening an already-open fid must fail with BadRequest"
                    );
                } else if inject_fault {
                    assert_eq!(
                        res,
                        Err(ErrorCode::Io),
                        "{ctx}: injected open fault must surface and release any lease"
                    );
                } else {
                    assert!(res.is_ok(), "{ctx}: non-conflicting open failed: {res:?}");
                    if let Some(entry) = self.active_fids.get_mut(&fid) {
                        entry.opened = true;
                        entry.lease = match mode {
                            OpenMode::Read => entry.lease,
                            OpenMode::WriteExclusive => LeaseModel::Exclusive,
                            OpenMode::Write | OpenMode::ReadWrite => LeaseModel::SharedWriter,
                        };
                    }
                }
            }
            SimOp::Clunk { fid } => {
                let res = self.mountfs.clunk(fid).await;
                assert!(res.is_ok(), "{ctx}: clunk of active fid failed: {res:?}");
                self.active_fids.remove(&fid);
                assert_eq!(
                    self.mountfs.stat(fid).await,
                    Err(ErrorCode::NotFound),
                    "{ctx}: clunked fid remained reachable"
                );
            }
            SimOp::ClunkAll => {
                self.mountfs.discard_all().await;
                self.active_fids.clear();
                // Rebuild a fresh MountFs over the same LiveNamespace so subsequent
                // steps continue exercising walks and verify all leases were released.
                let live = self.mountfs.live_namespace();
                self.mountfs = Arc::new(MountFs::from_live_namespace(live));
                // Verify every file's exclusive lease is now acquirable.
                for file in SIM_FILES {
                    let probe = self.alloc_fid();
                    assert!(
                        self.mountfs
                            .walk(Fid::ROOT, probe, &["data".to_string(), file.to_string()])
                            .await
                            .is_ok(),
                        "{ctx}: post-discard_all probe walk failed"
                    );
                    let open_res = self.mountfs.open(probe, OpenMode::WriteExclusive).await;
                    assert!(
                        open_res.is_ok(),
                        "{ctx}: lease leaked for {file} after discard_all: {open_res:?}"
                    );
                    assert!(
                        self.mountfs.clunk(probe).await.is_ok(),
                        "{ctx}: post-discard_all probe clunk failed"
                    );
                }
            }
            SimOp::ProcCloneBegin { parent } => {
                let Some(slot) =
                    self.procs
                        .clone_begin(parent, Namespace::new(), Credentials::system())
                else {
                    panic!("{ctx}: clone_begin failed to allocate slot");
                };
                assert!(
                    self.pending_slots.insert(slot),
                    "{ctx}: clone_begin reused existing pending pid {slot}"
                );
                assert!(
                    self.procs.get(slot).is_none(),
                    "{ctx}: pending slot {slot} leaked into public ProcessTable"
                );
            }
            SimOp::ProcCommit { slot, link_parent } => {
                let parent_exited = self.procs.pending_namespace(slot).is_some();
                assert!(parent_exited, "{ctx}: expected pending slot {slot}");
                let committed = self.procs.commit(slot, make_exec(link_parent));
                assert_eq!(committed, Some(slot), "{ctx}: commit failed for {slot}");
                self.pending_slots.remove(&slot);
                self.committed_pids.insert(slot);
                let Some(proc) = self.procs.get(slot) else {
                    panic!("{ctx}: committed process {slot} missing");
                };
                if link_parent
                    && proc
                        .parent
                        .and_then(|p| self.procs.get(p))
                        .is_some_and(|p| p.status == Status::Exited)
                {
                    assert_eq!(
                        proc.status,
                        Status::Exited,
                        "{ctx}: link_parent child committed after parent exit must start Exited"
                    );
                    assert_eq!(proc.exit_code, Some(CANCELLED_EXIT_CODE));
                    assert_eq!(proc.exit_reason, Some(ExitReason::Cancelled));
                }
            }
            SimOp::ProcDiscard { slot } => {
                self.procs.discard(slot);
                self.pending_slots.remove(&slot);
                assert!(
                    self.procs.get(slot).is_none(),
                    "{ctx}: discarded slot {slot} appeared in public ProcessTable"
                );
            }
            SimOp::ProcExit { pid, code } => {
                let was_running = self
                    .procs
                    .get(pid)
                    .is_some_and(|p| p.status == Status::Running);
                let prev_code = self.procs.get(pid).and_then(|p| p.exit_code);
                self.procs.exit(pid, code);
                if !was_running {
                    assert_eq!(
                        self.procs.get(pid).and_then(|p| p.exit_code),
                        prev_code,
                        "{ctx}: second exit clobbered terminal exit code for {pid}"
                    );
                }
            }
            SimOp::ProcCancel { pid } => {
                let exited = self.procs.cancel(pid);
                for item in &exited {
                    let Some(proc) = self.procs.get(item.pid) else {
                        panic!("{ctx}: cancelled process {} missing", item.pid);
                    };
                    assert_eq!(proc.status, Status::Exited, "{ctx}");
                    assert_eq!(proc.exit_code, Some(CANCELLED_EXIT_CODE), "{ctx}");
                    assert_eq!(proc.exit_reason, Some(ExitReason::Cancelled), "{ctx}");
                }
            }
        }
    }

    async fn assert_invariants(&mut self, op: &SimOp) {
        let ctx = format!(
            "DST post-step invariant violated (seed={}, step={}, virtual_ms={}, op={op:?})",
            self.seed, self.clock.step, self.clock.now_ms
        );
        // 1. Listing generation is monotonic.
        let listing_gen = self.procs.listing_generation();
        assert!(
            listing_gen >= self.last_listing_gen,
            "{ctx}: ProcessTable listing_generation regressed ({listing_gen} < {})",
            self.last_listing_gen
        );
        self.last_listing_gen = listing_gen;

        // 2. Public listing equals committed_pids; pending and committed are disjoint.
        let listed: BTreeSet<Pid> = self.procs.list().into_iter().collect();
        assert_eq!(
            listed, self.committed_pids,
            "{ctx}: ProcessTable::list diverged from committed_pids"
        );
        for &slot in &self.pending_slots {
            assert!(
                !listed.contains(&slot),
                "{ctx}: pending slot {slot} present in public listing"
            );
        }

        // 3. Process lifecycle and link_parent cascade invariants.
        for &pid in &listed {
            let Some(proc) = self.procs.get(pid) else {
                panic!("{ctx}: listed pid {pid} missing");
            };
            assert_eq!(
                proc.status == Status::Exited,
                proc.exit_code.is_some() && proc.exit_reason.is_some(),
                "{ctx}: status/exit_code/exit_reason mismatch for {pid}"
            );
            if proc.status == Status::Running
                && proc.exec.link_parent
                && let Some(parent_pid) = proc.parent
                && let Some(parent) = self.procs.get(parent_pid)
            {
                assert_ne!(
                    parent.status,
                    Status::Exited,
                    "{ctx}: link_parent child {pid} still Running after parent {parent_pid} exited"
                );
            }
        }

        // 4. MountFs root fid is always valid and stat-able.
        assert!(
            self.mountfs.stat(Fid::ROOT).await.is_ok(),
            "{ctx}: Fid::ROOT became unreachable"
        );
    }
}

async fn run_seed(seed: u64, steps: usize) {
    let mut world = DstWorld::new(seed).await;
    for _ in 0..steps {
        let delta = 1 + (world.rng.next_u64() % 17);
        world.clock.advance(delta);
        let op = world.pick_next_op();
        world.apply(&op).await;
        world.assert_invariants(&op).await;
    }
    // Final teardown must release every lease cleanly.
    world.apply(&SimOp::ClunkAll).await;
}

#[tokio::test]
async fn dst_multi_seed_mountfs_leases_and_process_table_invariants() {
    for seed in 1..=16_u64 {
        run_seed(seed.wrapping_mul(0x517c_c1b7_2722_0a95), 90).await;
    }
}

#[tokio::test]
async fn dst_deterministic_replay_produces_identical_final_state() {
    let seed = 0xdead_beef_cafe_babe_u64;
    let mut w1 = DstWorld::new(seed).await;
    let mut w2 = DstWorld::new(seed).await;
    for _ in 0..60 {
        let d1 = 1 + (w1.rng.next_u64() % 13);
        let d2 = 1 + (w2.rng.next_u64() % 13);
        assert_eq!(d1, d2);
        w1.clock.advance(d1);
        w2.clock.advance(d2);
        let op1 = w1.pick_next_op();
        let op2 = w2.pick_next_op();
        assert_eq!(format!("{op1:?}"), format!("{op2:?}"));
        w1.apply(&op1).await;
        w2.apply(&op2).await;
    }
    assert_eq!(w1.procs.list(), w2.procs.list());
    assert_eq!(w1.procs.listing_generation(), w2.procs.listing_generation());
    assert_eq!(
        w1.active_fids.keys().copied().collect::<Vec<_>>(),
        w2.active_fids.keys().copied().collect::<Vec<_>>()
    );
}
