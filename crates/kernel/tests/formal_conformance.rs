#![allow(clippy::expect_used, reason = "integration test helpers")]
//! Model-based conformance tests binding `formal/mountfs_lifecycle.qnt` to the
//! real Rust `ProcessTable` (`crates/kernel/src/process.rs`) and `MountFs`
//! (`crates/kernel/src/mountfs.rs`, `crates/kernel/src/mountfs/binding.rs`).
//!
//! Every transition mirrors a Quint action:
//! - Process lifecycle: `cloneBegin`, `cloneDiscard`, `cloneCommit`, `processExit`
//! - MountFs lifecycle: `reserve`, `complete`, `cancel`, `openOnce`, `release`
//!
//! After every single step we assert the Quint safety invariants
//! (`noRunningLinkedChildAfterParentExit`, `monotonicProcessState`, and
//! `noLeakedFids`) directly against the Rust implementations.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, Qid, Stat,
};
use alan_kernel::{
    Access, Credentials, ExecNamespaceManifest, ExecSpec, ExitReason, MountFs, Namespace, Pid,
    ProcessTable, Status,
};
use async_trait::async_trait;
use proptest::prelude::*;
use tokio::sync::oneshot;

#[derive(Debug, Clone)]
enum Action {
    CloneBegin {
        parent_idx: usize,
    },
    CloneDiscard {
        pending_idx: usize,
    },
    CloneCommit {
        pending_idx: usize,
        link_parent: bool,
    },
    ProcessExit {
        proc_idx: usize,
        reason_kind: u8,
    },
}

fn action_strategy() -> impl Strategy<Value = Action> {
    prop_oneof![
        (0usize..8).prop_map(|parent_idx| Action::CloneBegin { parent_idx }),
        (0usize..8).prop_map(|pending_idx| Action::CloneDiscard { pending_idx }),
        (0usize..8, any::<bool>()).prop_map(|(pending_idx, link_parent)| Action::CloneCommit {
            pending_idx,
            link_parent,
        }),
        (0usize..8, 0u8..3).prop_map(|(proc_idx, reason_kind)| Action::ProcessExit {
            proc_idx,
            reason_kind,
        }),
    ]
}

fn exec_spec(link_parent: bool) -> ExecSpec {
    ExecSpec {
        executable: "/bin/worker".into(),
        args: Vec::new(),
        namespace: ExecNamespaceManifest::default(),
        descriptors: BTreeMap::new(),
        link_parent,
    }
}

fn assert_quint_invariants(
    table: &ProcessTable,
    ever_exited: &mut BTreeSet<Pid>,
    recorded_exit_reason: &mut BTreeMap<Pid, ExitReason>,
) {
    let pids = table.list();

    // Update ghost history variables (mirrors `everExited` and `recordedExitReason`).
    for &pid in &pids {
        let proc = table.get(pid).expect("listed pid exists in ProcessTable");
        if proc.status == Status::Exited {
            let reason = proc
                .exit_reason
                .expect("exited process must record an ExitReason");
            assert!(
                proc.exit_code.is_some(),
                "exited process {pid:?} must record an exit_code"
            );
            ever_exited.insert(pid);
            let first_reason = *recorded_exit_reason.entry(pid).or_insert(reason);
            assert_eq!(
                reason, first_reason,
                "monotonicProcessState violated: exit_reason mutated for {pid:?}"
            );
        } else {
            assert!(
                proc.exit_reason.is_none() && proc.exit_code.is_none(),
                "running process {pid:?} must not carry terminal exit fields"
            );
        }
    }

    // Invariant 1 (monotonicProcessState): once exited, a process remains Exited forever
    // with its original ExitReason preserved.
    for &pid in ever_exited.iter() {
        let proc = table
            .get(pid)
            .expect("exited process must remain addressable in ProcessTable");
        assert_eq!(proc.status, Status::Exited);
        assert_eq!(proc.exit_reason, recorded_exit_reason.get(&pid).copied());
    }

    // Invariant 2 (noRunningLinkedChildAfterParentExit): no running `link_parent` child
    // may ever exist once its parent has entered `Exited`.
    for &pid in &pids {
        let proc = table.get(pid).expect("listed pid exists");
        if proc.status == Status::Running
            && proc.exec.link_parent
            && let Some(parent_pid) = proc.parent
            && let Some(parent) = table.get(parent_pid)
        {
            assert_ne!(
                parent.status,
                Status::Exited,
                "noRunningLinkedChildAfterParentExit violated: {pid:?} running after parent {parent_pid:?} exited"
            );
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn process_table_conforms_to_mountfs_lifecycle_quint_invariants(
        actions in prop::collection::vec(action_strategy(), 1..40)
    ) {
        let mut table = ProcessTable::new();
        let root_slot = table
            .clone_begin(None, Namespace::new(), Credentials::system())
            .expect("root slot allocation");
        let root_pid = table
            .commit(root_slot, exec_spec(false))
            .expect("root commit");

        let mut pending_slots: Vec<Pid> = Vec::new();
        let mut ever_exited = BTreeSet::new();
        let mut recorded_exit_reason = BTreeMap::new();
        assert_eq!(table.list(), vec![root_pid]);
        assert_quint_invariants(&table, &mut ever_exited, &mut recorded_exit_reason);

        for action in actions {
            match action {
                Action::CloneBegin { parent_idx } => {
                    let committed = table.list();
                    if !committed.is_empty() && pending_slots.len() < 8 {
                        let parent = committed[parent_idx % committed.len()];
                        if let Some(slot) =
                            table.clone_begin(Some(parent), Namespace::new(), Credentials::user("u"))
                        {
                            pending_slots.push(slot);
                        }
                    }
                }
                Action::CloneDiscard { pending_idx } => {
                    if !pending_slots.is_empty() {
                        let slot = pending_slots.remove(pending_idx % pending_slots.len());
                        table.discard(slot);
                    }
                }
                Action::CloneCommit {
                    pending_idx,
                    link_parent,
                } => {
                    if !pending_slots.is_empty() {
                        let slot = pending_slots.remove(pending_idx % pending_slots.len());
                        let _ = table.commit(slot, exec_spec(link_parent));
                    }
                }
                Action::ProcessExit {
                    proc_idx,
                    reason_kind,
                } => {
                    let committed = table.list();
                    if !committed.is_empty() {
                        let pid = committed[proc_idx % committed.len()];
                        match reason_kind {
                            0 => {
                                table.exit(pid, 0);
                            }
                            1 => {
                                let _ = table.exit_with_reason(pid, 1, ExitReason::Failed);
                            }
                            _ => {
                                let _ = table.cancel(pid);
                            }
                        }
                    }
                }
            }

            assert_quint_invariants(&table, &mut ever_exited, &mut recorded_exit_reason);
        }
    }
}

// ---------------------------------------------------------------------------
// MountFs walk / create / open / release conformance (mirrors `noLeakedFids` in Quint)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum MountAction {
    Reserve { ofid_idx: usize, create: bool },
    OpenOnce { ofid_idx: usize },
    Complete { ofid_idx: usize },
    Cancel { ofid_idx: usize, via_drop: bool },
    Release { ofid_idx: usize },
}

fn mount_action_strategy() -> impl Strategy<Value = MountAction> {
    prop_oneof![
        (0usize..3, any::<bool>())
            .prop_map(|(ofid_idx, create)| MountAction::Reserve { ofid_idx, create }),
        (0usize..3).prop_map(|ofid_idx| MountAction::OpenOnce { ofid_idx }),
        (0usize..3).prop_map(|ofid_idx| MountAction::Complete { ofid_idx }),
        (0usize..3, any::<bool>())
            .prop_map(|(ofid_idx, via_drop)| MountAction::Cancel { ofid_idx, via_drop }),
        (0usize..3).prop_map(|ofid_idx| MountAction::Release { ofid_idx }),
    ]
}

struct MockBackingState {
    live_fids: BTreeSet<Fid>,
    pending_gates: BTreeMap<Fid, oneshot::Sender<()>>,
    pause_reply: Option<std::sync::mpsc::Receiver<()>>,
    started_notify: Option<oneshot::Sender<Fid>>,
}

struct GatedBackingServer {
    state: Arc<Mutex<MockBackingState>>,
}

impl GatedBackingServer {
    fn new() -> (Self, Arc<Mutex<MockBackingState>>) {
        let state = Arc::new(Mutex::new(MockBackingState {
            live_fids: BTreeSet::new(),
            pending_gates: BTreeMap::new(),
            pause_reply: None,
            started_notify: None,
        }));
        (
            Self {
                state: Arc::clone(&state),
            },
            state,
        )
    }
}

#[async_trait]
impl FileServer for GatedBackingServer {
    async fn walk(&self, _fid: Fid, newfid: Fid, _names: &[String]) -> Result<Qid, ErrorCode> {
        // The permanent parent directory is outside the modelled handle pool.
        if _names.is_empty() {
            return Ok(Qid {
                kind: FileKind::Dir,
                version: 0,
                path: 0,
            });
        }
        let (gate_tx, gate_rx) = oneshot::channel();
        let pause_reply = {
            let mut st = self.state.lock().expect("mock backing lock");
            assert!(
                st.live_fids.insert(newfid),
                "noLeakedFids violated: duplicate backing fid {newfid:?} allocated"
            );
            st.pending_gates.insert(newfid, gate_tx);
            if let Some(notify) = st.started_notify.take() {
                let _ = notify.send(newfid);
            }
            st.pause_reply.take()
        };
        if let Some(resume) = pause_reply {
            // Only used on a dedicated blocking thread. Yielding here would
            // re-poll the biased cancellation branch before returning success.
            resume
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("resume the paused backing reply");
        } else {
            let _ = gate_rx.await;
        }
        Ok(Qid {
            kind: FileKind::File,
            version: 0,
            path: 1,
        })
    }

    async fn open(&self, fid: Fid, _mode: OpenMode) -> Result<Qid, ErrorCode> {
        if !self
            .state
            .lock()
            .expect("mock backing lock")
            .live_fids
            .contains(&fid)
        {
            return Err(ErrorCode::NotFound);
        }
        Ok(Qid {
            kind: FileKind::File,
            version: 0,
            path: 1,
        })
    }

    async fn read(&self, _fid: Fid, _offset: Offset, _count: u32) -> Result<Vec<u8>, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn write(&self, _fid: Fid, _offset: Offset, _data: &[u8]) -> Result<u32, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn stat(&self, _fid: Fid) -> Result<Stat, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn create(
        &self,
        _dir_fid: Fid,
        _newfid: Fid,
        _name: &str,
        _kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        self.walk(_dir_fid, _newfid, &[_name.into()]).await
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        let mut st = self.state.lock().expect("mock backing lock");
        st.live_fids.remove(&fid);
        st.pending_gates.remove(&fid);
        Ok(())
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.discard(fid).await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OuterFidState {
    Free,
    Reserved(Fid),
    Bound(Fid),
    Opened(Fid),
}

fn assert_mountfs_invariants(
    outer_fids: &BTreeMap<Fid, OuterFidState>,
    backing_state: &Arc<Mutex<MockBackingState>>,
) {
    let live = backing_state
        .lock()
        .expect("mock backing lock")
        .live_fids
        .clone();

    let mut owned_backing = BTreeSet::new();
    for (&ofid, &state) in outer_fids {
        match state {
            OuterFidState::Free => {}
            OuterFidState::Reserved(bfid)
            | OuterFidState::Bound(bfid)
            | OuterFidState::Opened(bfid) => {
                assert!(
                    live.contains(&bfid),
                    "noLeakedFids violated: outer fid {ofid:?} references non-live backing fid {bfid:?}"
                );
                assert!(
                    owned_backing.insert(bfid),
                    "noLeakedFids violated: backing fid {bfid:?} owned by multiple outer fids"
                );
            }
        }
    }

    assert_eq!(
        live, owned_backing,
        "noLeakedFids violated: leaked or unowned backing fids (live={live:?}, owned={owned_backing:?})"
    );
}

async fn wait_until_backing_clunked(backing_state: &Arc<Mutex<MockBackingState>>, bfid: Fid) {
    for _ in 0..200 {
        if !backing_state
            .lock()
            .expect("mock backing lock")
            .live_fids
            .contains(&bfid)
        {
            return;
        }
        tokio::task::yield_now().await;
    }
}

async fn mount_fixture() -> (Arc<MountFs>, Arc<Mutex<MockBackingState>>, Fid) {
    let (server, backing_state) = GatedBackingServer::new();
    let mut ns = Namespace::new();
    ns.mount(
        "/mnt",
        InProcessTransport::new(Arc::new(server)),
        Access::ReadWrite,
    );
    let mountfs = Arc::new(MountFs::new(ns));

    let parent = Fid::new(4);
    mountfs
        .walk(Fid::ROOT, parent, &["mnt".into()])
        .await
        .expect("walk mount fixture");
    (mountfs, backing_state, parent)
}

#[tokio::test]
async fn late_reply_after_reuse_preserves_the_replacement() {
    for create in [false, true] {
        let (fs, backing, parent) = mount_fixture().await;
        let outer = Fid::new(1);
        let (resume, pause) = std::sync::mpsc::channel();
        let (started, old) = oneshot::channel();
        {
            let mut state = backing.lock().unwrap();
            state.pause_reply = Some(pause);
            state.started_notify = Some(started);
        }
        let worker = fs.clone();
        let delayed = tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(async move {
                if create {
                    worker.create(parent, outer, "old", FileKind::File).await
                } else {
                    worker.walk(parent, outer, &["old".into()]).await
                }
            })
        });
        let timeout = std::time::Duration::from_secs(10);
        let old = tokio::time::timeout(timeout, old).await.unwrap().unwrap();
        fs.clunk(outer).await.unwrap();
        let (started, replacement) = oneshot::channel();
        backing.lock().unwrap().started_notify = Some(started);
        let worker = fs.clone();
        let next = tokio::spawn(async move { worker.walk(parent, outer, &["new".into()]).await });
        let replacement = tokio::time::timeout(timeout, replacement)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(old, replacement);

        resume.send(()).unwrap();
        assert_eq!(delayed.await.unwrap(), Err(ErrorCode::BadRequest));
        assert_mountfs_invariants(
            &BTreeMap::from([(outer, OuterFidState::Reserved(replacement))]),
            &backing,
        );
        backing
            .lock()
            .unwrap()
            .pending_gates
            .remove(&replacement)
            .unwrap()
            .send(())
            .unwrap();
        next.await.unwrap().unwrap();
        fs.open(outer, OpenMode::Read).await.unwrap();
        fs.clunk(outer).await.unwrap();
        assert_mountfs_invariants(&BTreeMap::from([(outer, OuterFidState::Free)]), &backing);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn mountfs_conforms_to_mountfs_lifecycle_quint_invariants(
        actions in prop::collection::vec(mount_action_strategy(), 1..30)
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("tokio current_thread runtime");

        rt.block_on(async move {
            let (mountfs, backing_state, parent) = mount_fixture().await;
            let pool = [Fid::new(1), Fid::new(2), Fid::new(3)];
            let mut outer_fids: BTreeMap<Fid, OuterFidState> =
                pool.into_iter().map(|f| (f, OuterFidState::Free)).collect();
            let mut in_flight: BTreeMap<
                Fid,
                tokio::task::JoinHandle<Result<Qid, ErrorCode>>,
            > = BTreeMap::new();

            assert_mountfs_invariants(&outer_fids, &backing_state);

            for action in actions {
                match action {
                    MountAction::Reserve { ofid_idx, create } => {
                        let ofid = pool[ofid_idx % pool.len()];
                        if outer_fids[&ofid] != OuterFidState::Free {
                            continue;
                        }
                        let (started_tx, started_rx) = oneshot::channel();
                        backing_state
                            .lock()
                            .expect("mock backing lock")
                            .started_notify = Some(started_tx);
                        let fs = Arc::clone(&mountfs);
                        let handle = tokio::spawn(async move {
                            if create {
                                fs.create(parent, ofid, "file", FileKind::File).await
                            } else {
                                fs.walk(Fid::ROOT, ofid, &["mnt".into(), "file".into()]).await
                            }
                        });
                        let bfid = started_rx.await.expect("backing walk started");
                        outer_fids.insert(ofid, OuterFidState::Reserved(bfid));
                        in_flight.insert(ofid, handle);
                    }
                    MountAction::Complete { ofid_idx } => {
                        let ofid = pool[ofid_idx % pool.len()];
                        let OuterFidState::Reserved(bfid) = outer_fids[&ofid] else {
                            continue;
                        };
                        if let Some(gate) = backing_state
                            .lock()
                            .expect("mock backing lock")
                            .pending_gates
                            .remove(&bfid)
                        {
                            let _ = gate.send(());
                        }
                        let handle = in_flight.remove(&ofid).expect("in-flight walk handle");
                        let resp = handle.await.expect("walk task join");
                        assert!(resp.is_ok(), "walk commit failed: {resp:?}");
                        outer_fids.insert(ofid, OuterFidState::Bound(bfid));
                    }
                    MountAction::Cancel { ofid_idx, via_drop } => {
                        let ofid = pool[ofid_idx % pool.len()];
                        let OuterFidState::Reserved(bfid) = outer_fids[&ofid] else {
                            continue;
                        };
                        let handle = in_flight.remove(&ofid).expect("in-flight walk handle");
                        if via_drop {
                            handle.abort();
                            let _ = handle.await;
                        } else {
                            let clunk = mountfs.clunk(ofid).await;
                            assert!(clunk.is_ok(), "cancel clunk failed: {clunk:?}");
                            let _ = handle.await;
                        }
                        wait_until_backing_clunked(&backing_state, bfid).await;
                        outer_fids.insert(ofid, OuterFidState::Free);
                    }
                    MountAction::OpenOnce { ofid_idx } => {
                        let ofid = pool[ofid_idx % pool.len()];
                        match outer_fids[&ofid] {
                            OuterFidState::Bound(bfid) => {
                                mountfs.open(ofid, OpenMode::Read).await.unwrap();
                                outer_fids.insert(ofid, OuterFidState::Opened(bfid));
                            }
                            OuterFidState::Opened(_) => assert_eq!(mountfs.open(ofid, OpenMode::Read).await, Err(ErrorCode::BadRequest)),
                            _ => {}
                        }
                    }
                    MountAction::Release { ofid_idx } => {
                        let ofid = pool[ofid_idx % pool.len()];
                        let (OuterFidState::Bound(bfid) | OuterFidState::Opened(bfid)) = outer_fids[&ofid] else {
                            continue;
                        };
                        let clunk = mountfs.clunk(ofid).await;
                        assert!(clunk.is_ok(), "bound clunk failed: {clunk:?}");
                        wait_until_backing_clunked(&backing_state, bfid).await;
                        outer_fids.insert(ofid, OuterFidState::Free);
                    }
                }

                assert_mountfs_invariants(&outer_fids, &backing_state);
            }

            // Teardown: cancel all remaining pending walks, clunk all bound fids,
            // and verify zero backing fids leaked.
            for ofid in pool {
                match outer_fids[&ofid] {
                    OuterFidState::Free => {}
                    OuterFidState::Reserved(bfid) => {
                        let handle = in_flight.remove(&ofid).expect("in-flight walk handle");
                        let _ = mountfs.clunk(ofid).await;
                        let _ = handle.await;
                        wait_until_backing_clunked(&backing_state, bfid).await;
                        outer_fids.insert(ofid, OuterFidState::Free);
                    }
                    OuterFidState::Bound(bfid) | OuterFidState::Opened(bfid) => {
                        let _ = mountfs.clunk(ofid).await;
                        wait_until_backing_clunked(&backing_state, bfid).await;
                        outer_fids.insert(ofid, OuterFidState::Free);
                    }
                }
            }
            assert_mountfs_invariants(&outer_fids, &backing_state);
            assert!(
                backing_state
                    .lock()
                    .expect("mock backing lock")
                    .live_fids
                    .is_empty(),
                "noLeakedFids violated at teardown"
            );
        });
    }
}
