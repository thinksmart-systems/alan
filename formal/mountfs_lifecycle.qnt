// Formal state-machine specification of Alan's MountFs walk/create/open/release
// ownership protocol (crates/kernel/src/mountfs/binding.rs) and Process
// lifecycle with link_parent cascade cancellation (crates/kernel/src/process.rs).
//
// `just formal-check` typechecks and samples traces through 50 steps.
// `just formal-verify` checks every trace through four transitions with Apalache
// (Java 21). This is bounded model checking, not a proof about the Rust runtime.

module mountfs_lifecycle {
  // Small finite domains for bounded model checking and simulation.
  pure val OUTER_FIDS: Set[int] = Set(1, 2, 3)
  pure val BACKING_FIDS: Set[int] = Set(10, 11, 12, 13)
  pure val PIDS: Set[int] = Set(1, 2, 3, 4)
  pure val ROOT_PID: int = 1
  pure val NO_FID: int = 0
  pure val NO_PARENT: int = 0
  pure val EXIT_REASONS: Set[str] = Set("Normal", "Failed", "Cancelled")

  // MountFs outer fid table entry.
  // state in { "Free", "Reserved", "Bound", "Opened" }
  type FidEntry = {
    state: str,
    backingFid: int,
  }

  // Kernel process table entry.
  // status in { "Absent", "Pending", "Running", "Exited" }
  // exitReason in { "None", "Normal", "Failed", "Cancelled" }
  type ProcEntry = {
    status: str,
    parent: int,
    linkParent: bool,
    exitReason: str,
  }

  // MountFs state.
  var outerFids: int -> FidEntry
  var backingFids: Set[int]
  var reservations: Set[int]
  // A backing operation can finish inside a poll while clunk concurrently
  // discards its fid. Remember the response, never a second live binding.
  var lateReplies: int -> int

  // ProcessTable state + history ghost variables for monotonicity invariants.
  var procs: int -> ProcEntry
  var everExited: Set[int]
  var recordedExitReason: int -> str

  // Compute all running descendants linked via link_parent from a set of exited roots.
  // Because |PIDS| = 4, 3 fixed-point expansion steps reach full transitive closure.
  pure def expandLinkedStep(
    table: int -> ProcEntry,
    exiting: Set[int]
  ): Set[int] = {
    exiting.union(
      PIDS.filter(p =>
        table.get(p).status == "Running"
          and table.get(p).linkParent
          and table.get(p).parent.in(exiting)
      )
    )
  }

  pure def linkedCascade(
    table: int -> ProcEntry,
    rootPid: int
  ): Set[int] = {
    val s1 = expandLinkedStep(table, Set(rootPid))
    val s2 = expandLinkedStep(table, s1)
    expandLinkedStep(table, s2)
  }

  action init = all {
    outerFids' = OUTER_FIDS.mapBy(_ => { state: "Free", backingFid: NO_FID }),
    backingFids' = Set(),
    reservations' = Set(),
    lateReplies' = BACKING_FIDS.mapBy(_ => NO_FID),
    procs' = PIDS.mapBy(pid =>
      if (pid == ROOT_PID) {
        { status: "Running", parent: NO_PARENT, linkParent: false, exitReason: "None" }
      } else {
        { status: "Absent", parent: NO_PARENT, linkParent: false, exitReason: "None" }
      }
    ),
    everExited' = Set(),
    recordedExitReason' = PIDS.mapBy(_ => "None"),
  }

  // ---------------------------------------------------------------------------
  // MountFs walk / clunk / cancel transitions (mirrors binding::PendingBinding)
  // ---------------------------------------------------------------------------

  // Begin a backing walk or create: reserve a Free outer fid and allocate a
  // fresh backing fid owned by PendingBinding until commit or cancel.
  action reserve(ofid: int, bfid: int): bool = all {
    ofid.in(OUTER_FIDS),
    bfid.in(BACKING_FIDS),
    outerFids.get(ofid).state == "Free",
    not(bfid.in(backingFids)),
    lateReplies.get(bfid) == NO_FID,
    outerFids' = outerFids.set(ofid, { state: "Reserved", backingFid: bfid }),
    backingFids' = backingFids.union(Set(bfid)),
    reservations' = reservations.union(Set(ofid)),
    lateReplies' = lateReplies,
    procs' = procs,
    everExited' = everExited,
    recordedExitReason' = recordedExitReason,
  }

  // A successful reply can publish only its own reservation. A stale reply
  // finishes the old operation without touching a replacement binding.
  action complete(ofid: int, bfid: int): bool = all {
    ofid.in(OUTER_FIDS),
    bfid.in(BACKING_FIDS),
    val current = outerFids.get(ofid)
    if (current.backingFid == bfid) {
      all {
        current.state == "Reserved",
        outerFids' = outerFids.set(ofid, { state: "Bound", backingFid: bfid }),
        reservations' = reservations.exclude(Set(ofid)),
        lateReplies' = lateReplies,
      }
    } else {
      all {
        lateReplies.get(bfid) == ofid,
        outerFids' = outerFids,
        reservations' = reservations,
        lateReplies' = lateReplies.set(bfid, NO_FID),
      }
    },
    backingFids' = backingFids,
    procs' = procs,
    everExited' = everExited,
    recordedExitReason' = recordedExitReason,
  }

  // Cancel or drop an in-flight PendingBinding: remove the reserved outer fid and
  // discard its backing fid so no backing fid leaks.
  action cancel(ofid: int, replyInFlight: bool): bool = all {
    ofid.in(reservations),
    outerFids.get(ofid).state == "Reserved",
    val bfid = outerFids.get(ofid).backingFid
    all {
      outerFids' = outerFids.set(ofid, { state: "Free", backingFid: NO_FID }),
      backingFids' = backingFids.exclude(Set(bfid)),
      reservations' = reservations.exclude(Set(ofid)),
      lateReplies' = if (replyInFlight) lateReplies.set(bfid, ofid) else lateReplies,
    },
    procs' = procs,
    everExited' = everExited,
    recordedExitReason' = recordedExitReason,
  }

  action openOnce(ofid: int): bool = all {
    ofid.in(OUTER_FIDS),
    outerFids.get(ofid).state == "Bound",
    outerFids' = outerFids.set(ofid, { state: "Opened", backingFid: outerFids.get(ofid).backingFid }),
    backingFids' = backingFids,
    reservations' = reservations,
    lateReplies' = lateReplies,
    procs' = procs,
    everExited' = everExited,
    recordedExitReason' = recordedExitReason,
  }

  // Clunk, discard or successful remove consumes the published handle.
  action release(ofid: int): bool = all {
    ofid.in(OUTER_FIDS),
    outerFids.get(ofid).state.in(Set("Bound", "Opened")),
    val bfid = outerFids.get(ofid).backingFid
    all {
      outerFids' = outerFids.set(ofid, { state: "Free", backingFid: NO_FID }),
      backingFids' = backingFids.exclude(Set(bfid)),
      reservations' = reservations,
      lateReplies' = lateReplies,
    },
    procs' = procs,
    everExited' = everExited,
    recordedExitReason' = recordedExitReason,
  }

  // ---------------------------------------------------------------------------
  // Process lifecycle transitions (mirrors ProcessTable)
  // ---------------------------------------------------------------------------

  // Stage a pending clone slot for an Absent pid under a committed parent.
  action cloneBegin(parentPid: int, childPid: int, linked: bool): bool = all {
    parentPid.in(PIDS),
    childPid.in(PIDS),
    parentPid != childPid,
    procs.get(parentPid).status == "Running" or procs.get(parentPid).status == "Exited",
    procs.get(childPid).status == "Absent",
    procs' = procs.set(childPid, {
      status: "Pending",
      parent: parentPid,
      linkParent: linked,
      exitReason: "None",
    }),
    outerFids' = outerFids,
    backingFids' = backingFids,
    reservations' = reservations,
    lateReplies' = lateReplies,
    everExited' = everExited,
    recordedExitReason' = recordedExitReason,
  }

  // Discard a pending clone slot before commit.
  action cloneDiscard(childPid: int): bool = all {
    childPid.in(PIDS),
    procs.get(childPid).status == "Pending",
    procs' = procs.set(childPid, {
      status: "Absent",
      parent: NO_PARENT,
      linkParent: false,
      exitReason: "None",
    }),
    outerFids' = outerFids,
    backingFids' = backingFids,
    reservations' = reservations,
    lateReplies' = lateReplies,
    everExited' = everExited,
    recordedExitReason' = recordedExitReason,
  }

  // Commit a pending clone slot. If linkParent is true and the parent has
  // already exited, commit directly into the terminal Cancelled state so no
  // linked orphan can ever run.
  action cloneCommit(childPid: int): bool = all {
    childPid.in(PIDS),
    procs.get(childPid).status == "Pending",
    val entry = procs.get(childPid)
    val parentExited =
      entry.linkParent
        and entry.parent != NO_PARENT
        and procs.get(entry.parent).status == "Exited"
    all {
      if (parentExited) {
        all {
          procs' = procs.set(childPid, {
            status: "Exited",
            parent: entry.parent,
            linkParent: entry.linkParent,
            exitReason: "Cancelled",
          }),
          everExited' = everExited.union(Set(childPid)),
          recordedExitReason' = recordedExitReason.set(childPid, "Cancelled"),
        }
      } else {
        all {
          procs' = procs.set(childPid, {
            status: "Running",
            parent: entry.parent,
            linkParent: entry.linkParent,
            exitReason: "None",
          }),
          everExited' = everExited,
          recordedExitReason' = recordedExitReason,
        }
      },
      outerFids' = outerFids,
      backingFids' = backingFids,
      reservations' = reservations,
      lateReplies' = lateReplies,
    }
  }

  // Exit a Running process and cascade Cancelled to all live link_parent
  // descendants.
  action processExit(pid: int, reason: str): bool = all {
    pid.in(PIDS),
    reason.in(EXIT_REASONS),
    procs.get(pid).status == "Running",
    val cascade = linkedCascade(procs, pid)
    all {
      procs' = PIDS.mapBy(p =>
        if (p == pid) {
          {
            status: "Exited",
            parent: procs.get(p).parent,
            linkParent: procs.get(p).linkParent,
            exitReason: reason,
          }
        } else if (p.in(cascade)) {
          {
            status: "Exited",
            parent: procs.get(p).parent,
            linkParent: procs.get(p).linkParent,
            exitReason: "Cancelled",
          }
        } else {
          procs.get(p)
        }
      ),
      everExited' = everExited.union(cascade),
      recordedExitReason' = PIDS.mapBy(p =>
        if (p == pid) {
          reason
        } else if (p.in(cascade)) {
          "Cancelled"
        } else {
          recordedExitReason.get(p)
        }
      ),
      outerFids' = outerFids,
      backingFids' = backingFids,
      reservations' = reservations,
      lateReplies' = lateReplies,
    }
  }

  action step = any {
    nondet ofid = OUTER_FIDS.oneOf()
    nondet bfid = BACKING_FIDS.oneOf()
    reserve(ofid, bfid),

    nondet ofid = OUTER_FIDS.oneOf()
    nondet bfid = BACKING_FIDS.oneOf()
    complete(ofid, bfid),

    nondet ofid = OUTER_FIDS.oneOf()
    openOnce(ofid),

    nondet ofid = OUTER_FIDS.oneOf()
    nondet replyInFlight = Set(true, false).oneOf()
    cancel(ofid, replyInFlight),

    nondet ofid = OUTER_FIDS.oneOf()
    release(ofid),

    nondet parentPid = PIDS.oneOf()
    nondet childPid = PIDS.oneOf()
    nondet linked = Set(true, false).oneOf()
    cloneBegin(parentPid, childPid, linked),

    nondet childPid = PIDS.oneOf()
    cloneDiscard(childPid),

    nondet childPid = PIDS.oneOf()
    cloneCommit(childPid),

    nondet pid = PIDS.oneOf()
    nondet reason = EXIT_REASONS.oneOf()
    processExit(pid, reason),
  }

  // ---------------------------------------------------------------------------
  // Safety Invariants
  // ---------------------------------------------------------------------------

  // 1. No leaked backing fids: every live backing fid is uniquely owned by a
  //    Reserved or Bound outer fid, and every Free outer fid holds NO_FID.
  val noLeakedFids: bool = all {
    BACKING_FIDS.forall(bf =>
      (lateReplies.get(bf) != NO_FID) implies not(bf.in(backingFids))
    ),
    backingFids.forall(bf =>
      OUTER_FIDS.exists(ofid =>
        outerFids.get(ofid).state != "Free" and outerFids.get(ofid).backingFid == bf
      )
    ),
    OUTER_FIDS.forall(ofid =>
      if (outerFids.get(ofid).state == "Free") {
        outerFids.get(ofid).backingFid == NO_FID
      } else {
        outerFids.get(ofid).backingFid.in(backingFids)
      }
    ),
    OUTER_FIDS.forall(f1 =>
      OUTER_FIDS.forall(f2 =>
        (f1 != f2 and outerFids.get(f1).state != "Free" and outerFids.get(f2).state != "Free")
          implies (outerFids.get(f1).backingFid != outerFids.get(f2).backingFid)
      )
    ),
    OUTER_FIDS.forall(ofid =>
      ofid.in(reservations) == (outerFids.get(ofid).state == "Reserved")
    ),
  }

  // 2. No running link_parent child after its parent has exited.
  val noRunningLinkedChildAfterParentExit: bool =
    PIDS.forall(pid =>
      (procs.get(pid).status == "Running"
        and procs.get(pid).linkParent
        and procs.get(pid).parent != NO_PARENT)
        implies (procs.get(procs.get(pid).parent).status != "Exited")
    )

  // 3. Monotonic process state: once a process enters Exited, it remains Exited
  //    forever and its recorded exit reason is never overwritten.
  val monotonicProcessState: bool = all {
    everExited.forall(pid =>
      procs.get(pid).status == "Exited"
        and procs.get(pid).exitReason == recordedExitReason.get(pid)
        and procs.get(pid).exitReason != "None"
    ),
    PIDS.forall(pid =>
      (procs.get(pid).status == "Exited") == (procs.get(pid).exitReason != "None")
    ),
  }

  // Combined safety invariant checked by `just formal-check`.
  val safetyInv: bool = all {
    noLeakedFids,
    noRunningLinkedChildAfterParentExit,
    monotonicProcessState,
  }

  run lateReplyAfterReuseTest =
    init
      .then(reserve(1, 10))
      .then(cancel(1, true))
      .then(reserve(1, 11))
      .then(complete(1, 10))
      .expect(safetyInv and outerFids.get(1) == { state: "Reserved", backingFid: 11 })
      .then(complete(1, 11))
      .expect(safetyInv and outerFids.get(1) == { state: "Bound", backingFid: 11 })
}
