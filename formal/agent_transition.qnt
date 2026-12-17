// Formal state-machine specification of Alan's Agent Machine turn, yield,
// and mid-turn compaction transition invariants
// (crates/agent-engine/src/agent_machine/transition_state.rs,
//  crates/agent-engine/src/runtime/transition.rs).
//
// `just formal-check` typechecks, runs explicit positive/negative traces, and
// samples traces through 50 steps.
// `just formal-verify` checks every trace through four transitions with Apalache
// (Java 21). This is bounded model checking, not a proof about the Rust runtime.

module agent_transition {
  // Mirrors AUTO_MID_TURN_COMPACTION_LIMIT in transition_state.rs.
  pure val MAX_MID_TURN_COMPACTIONS: int = 2
  pure val MAX_PENDING_YIELDS: int = 2
  pure val NO_TURN: int = 0

  // TurnActivityState in { "Idle", "Running", "Paused" }.
  var turnState: str
  var activeTurnId: int
  var nextTurnId: int
  var pendingYields: int

  // Durable tape / rollout sequence number and active turn boundary.
  var tapeSeq: int
  var prevTapeSeq: int
  var activeTurnStartSeq: int

  // Compaction counters and continuity anchor.
  var compactionsThisTurn: int
  var compactionCount: int
  var compactionBaseSeq: int
  var prevCompactionBaseSeq: int
  var summaryPresent: bool

  action init = all {
    turnState' = "Idle",
    activeTurnId' = NO_TURN,
    nextTurnId' = 1,
    pendingYields' = 0,
    tapeSeq' = 0,
    prevTapeSeq' = 0,
    activeTurnStartSeq' = 0,
    compactionsThisTurn' = 0,
    compactionCount' = 0,
    compactionBaseSeq' = 0,
    prevCompactionBaseSeq' = 0,
    summaryPresent' = false,
  }

  // Accept a new user submission while Idle (Idle -> Running).
  action beginTurn: bool = all {
    turnState == "Idle",
    turnState' = "Running",
    activeTurnId' = nextTurnId,
    nextTurnId' = nextTurnId + 1,
    pendingYields' = 0,
    prevTapeSeq' = tapeSeq,
    tapeSeq' = tapeSeq + 1,
    activeTurnStartSeq' = tapeSeq + 1,
    compactionsThisTurn' = 0,
    compactionCount' = compactionCount,
    prevCompactionBaseSeq' = compactionBaseSeq,
    compactionBaseSeq' = compactionBaseSeq,
    summaryPresent' = summaryPresent,
  }

  // Record an assistant/tool execution step on the durable tape (Running -> Running).
  action emitStep: bool = all {
    turnState == "Running",
    turnState' = "Running",
    activeTurnId' = activeTurnId,
    nextTurnId' = nextTurnId,
    pendingYields' = pendingYields,
    prevTapeSeq' = tapeSeq,
    tapeSeq' = tapeSeq + 1,
    activeTurnStartSeq' = activeTurnStartSeq,
    compactionsThisTurn' = compactionsThisTurn,
    compactionCount' = compactionCount,
    prevCompactionBaseSeq' = compactionBaseSeq,
    compactionBaseSeq' = compactionBaseSeq,
    summaryPresent' = summaryPresent,
  }

  // Yield for confirmation, structured input, or host mount approval.
  action pauseForYield: bool = all {
    turnState == "Running" or turnState == "Paused",
    pendingYields < MAX_PENDING_YIELDS,
    turnState' = "Paused",
    activeTurnId' = activeTurnId,
    nextTurnId' = nextTurnId,
    pendingYields' = pendingYields + 1,
    prevTapeSeq' = tapeSeq,
    tapeSeq' = tapeSeq + 1,
    activeTurnStartSeq' = activeTurnStartSeq,
    compactionsThisTurn' = compactionsThisTurn,
    compactionCount' = compactionCount,
    prevCompactionBaseSeq' = compactionBaseSeq,
    compactionBaseSeq' = compactionBaseSeq,
    summaryPresent' = summaryPresent,
  }

  // Resolve one pending yield; resume Running once all pending yields clear.
  action resolveYield: bool = all {
    turnState == "Paused",
    pendingYields > 0,
    turnState' = if (pendingYields == 1) "Running" else "Paused",
    activeTurnId' = activeTurnId,
    nextTurnId' = nextTurnId,
    pendingYields' = pendingYields - 1,
    prevTapeSeq' = tapeSeq,
    tapeSeq' = tapeSeq + 1,
    activeTurnStartSeq' = activeTurnStartSeq,
    compactionsThisTurn' = compactionsThisTurn,
    compactionCount' = compactionCount,
    prevCompactionBaseSeq' = compactionBaseSeq,
    compactionBaseSeq' = compactionBaseSeq,
    summaryPresent' = summaryPresent,
  }

  // Perform a bounded mid-turn compaction, appending a summary anchor monotonically.
  action midTurnCompact: bool = all {
    turnState == "Running",
    compactionsThisTurn < MAX_MID_TURN_COMPACTIONS,
    tapeSeq > compactionBaseSeq,
    turnState' = "Running",
    activeTurnId' = activeTurnId,
    nextTurnId' = nextTurnId,
    pendingYields' = pendingYields,
    prevTapeSeq' = tapeSeq,
    tapeSeq' = tapeSeq + 1,
    activeTurnStartSeq' = activeTurnStartSeq,
    compactionsThisTurn' = compactionsThisTurn + 1,
    compactionCount' = compactionCount + 1,
    prevCompactionBaseSeq' = compactionBaseSeq,
    compactionBaseSeq' = tapeSeq + 1,
    summaryPresent' = true,
  }

  // Complete the active turn cleanly (Running -> Idle).
  action completeTurn: bool = all {
    turnState == "Running",
    pendingYields == 0,
    turnState' = "Idle",
    activeTurnId' = NO_TURN,
    nextTurnId' = nextTurnId,
    pendingYields' = 0,
    prevTapeSeq' = tapeSeq,
    tapeSeq' = tapeSeq + 1,
    activeTurnStartSeq' = 0,
    compactionsThisTurn' = 0,
    compactionCount' = compactionCount,
    prevCompactionBaseSeq' = compactionBaseSeq,
    compactionBaseSeq' = compactionBaseSeq,
    summaryPresent' = summaryPresent,
  }

  // Cancel the active turn from Running or Paused (Running|Paused -> Idle).
  action cancelTurn: bool = all {
    turnState == "Running" or turnState == "Paused",
    turnState' = "Idle",
    activeTurnId' = NO_TURN,
    nextTurnId' = nextTurnId,
    pendingYields' = 0,
    prevTapeSeq' = tapeSeq,
    tapeSeq' = tapeSeq + 1,
    activeTurnStartSeq' = 0,
    compactionsThisTurn' = 0,
    compactionCount' = compactionCount,
    prevCompactionBaseSeq' = compactionBaseSeq,
    compactionBaseSeq' = compactionBaseSeq,
    summaryPresent' = summaryPresent,
  }

  action step = any {
    beginTurn,
    emitStep,
    pauseForYield,
    resolveYield,
    midTurnCompact,
    completeTurn,
    cancelTurn,
  }

  // ---------------------------------------------------------------------------
  // Safety Invariants
  // ---------------------------------------------------------------------------

  // 1. Turn activity state stays within the valid enum domain.
  val validTurnState: bool =
    turnState.in(Set("Idle", "Running", "Paused"))

  // 2. Single active turn discipline: Idle clears active turn/yield/compaction
  //    counters; Running/Paused bind a unique activeTurnId and start sequence.
  val singleActiveTurn: bool = all {
    (turnState == "Idle") == (activeTurnId == NO_TURN),
    (turnState == "Idle") implies (
      activeTurnStartSeq == 0 and pendingYields == 0 and compactionsThisTurn == 0
    ),
    (turnState != "Idle") implies (
      activeTurnId > 0
        and activeTurnId < nextTurnId
        and activeTurnStartSeq > 0
        and activeTurnStartSeq <= tapeSeq
    ),
    (turnState == "Paused") == (pendingYields > 0),
    pendingYields >= 0 and pendingYields <= MAX_PENDING_YIELDS,
  }

  // 3. Monotonic durable tape/rollout sequence across all transitions & compactions.
  val monotonicTapeSeq: bool = all {
    prevTapeSeq >= 0,
    tapeSeq >= prevTapeSeq,
  }

  // 4. Mid-turn compactions never exceed AUTO_MID_TURN_COMPACTION_LIMIT.
  val boundedMidTurnCompaction: bool = all {
    compactionsThisTurn >= 0,
    compactionsThisTurn <= MAX_MID_TURN_COMPACTIONS,
  }

  // 5. Compaction continuity: summary anchor is monotonic, never exceeds tapeSeq,
  //    and remains present once any compaction has occurred.
  val compactionContinuity: bool = all {
    prevCompactionBaseSeq >= 0,
    compactionBaseSeq >= prevCompactionBaseSeq,
    compactionBaseSeq <= tapeSeq,
    summaryPresent == (compactionCount > 0),
    (compactionCount > 0) implies (compactionBaseSeq > 0),
  }

  // Combined safety invariant checked by `just formal-check` and `just formal-verify`.
  val safetyInv: bool = all {
    validTurnState,
    singleActiveTurn,
    monotonicTapeSeq,
    boundedMidTurnCompaction,
    compactionContinuity,
  }

  // ---------------------------------------------------------------------------
  // Explicit Traces (Positive + Negative Fault Traces)
  // ---------------------------------------------------------------------------

  run normalTurnWithCompactionTest =
    init
      .then(beginTurn)
      .then(emitStep)
      .then(midTurnCompact)
      .then(emitStep)
      .then(completeTurn)
      .expect(
        safetyInv
          and turnState == "Idle"
          and compactionCount == 1
          and summaryPresent
          and tapeSeq == 5
      )

  run yieldPauseResumeAndCancelTest =
    init
      .then(beginTurn)
      .then(pauseForYield)
      .then(resolveYield)
      .then(pauseForYield)
      .then(cancelTurn)
      .expect(
        safetyInv
          and turnState == "Idle"
          and pendingYields == 0
          and tapeSeq == 5
      )

  // Negative fault trace: overlapping beginTurn while Running must be rejected.
  run negativeOverlappingTurnRejectedTest =
    init
      .then(beginTurn)
      .expect(safetyInv and turnState == "Running" and activeTurnId == 1)
      .then(beginTurn.fail())

  // Negative fault trace: exceeding MAX_MID_TURN_COMPACTIONS in one turn must be rejected.
  run negativeCompactionLimitRejectedTest =
    init
      .then(beginTurn)
      .then(midTurnCompact)
      .then(emitStep)
      .then(midTurnCompact)
      .then(emitStep)
      .expect(safetyInv and compactionsThisTurn == MAX_MID_TURN_COMPACTIONS)
      .then(midTurnCompact.fail())
}
