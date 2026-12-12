//! Model-based conformance tests binding `formal/mountfs_lifecycle.qnt` to the
//! real Rust `ProcessTable` implementation (`crates/kernel/src/process.rs`).
//!
//! Every transition mirrors a Quint action (`cloneBegin`, `cloneDiscard`,
//! `cloneCommit`, `processExit`), and after every single step we assert all
//! Quint safety invariants (`noRunningLinkedChildAfterParentExit`,
//! `monotonicProcessState`, and terminal exit-reason immutability) directly on
//! the Rust `ProcessTable`.

use std::collections::{BTreeMap, BTreeSet};

use alan_kernel::{
    Credentials, ExecNamespaceManifest, ExecSpec, ExitReason, Namespace, Pid, ProcessTable, Status,
};
use proptest::prelude::*;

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
