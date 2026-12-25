// Formal state-machine specification of Alan's sticky context-taint gating,
// BrowserFS/DesktopFS Takeover lock with Host-signed release, single-use
// Host-signed egress approvals, and Owner Companion `/mnt/term` revocation
// (crates/agent-engine/src/agent_machine/context_taint.rs,
//  crates/agent-engine/src/policy/taint.rs,
//  crates/service-manager/src/browserfs/{mod,act,ctl}.rs,
//  crates/service-manager/src/desktopfs/mod.rs,
//  crates/service-manager/src/companion_term/{manager,boundary}.rs).
//
// `just formal-check` typechecks, runs explicit positive/negative traces, and
// samples traces through 50 steps.
// `just formal-verify` checks every trace through four transitions with Apalache
// (Java 21). This is bounded model checking, not a proof about the Rust runtime.

module taint_and_takeover {
  // Small finite domains for bounded model checking and simulation.
  pure val UNTRUSTED_SOURCES: Set[str] = Set(
    "BrowserRead",
    "SubagentOutput",
    "GithubRead",
    "ThirdPartyMcp"
  )
  pure val EGRESS_KINDS: Set[str] = Set("ExternalEgress", "TermMutation")
  pure val REVOKE_REASONS: Set[str] = Set(
    "ToggleOff",
    "ScreenLocked",
    "IdleTimeout",
    "TransportDisconnected"
  )
  pure val MAX_TERM_HANDLES: int = 2
  pure val MAX_COMPACTIONS: int = 10

  // Sticky continuity taint state.
  var contextTainted: bool
  var taintStickySinceReset: bool
  var compactionCount: int

  // BrowserFS / DesktopFS human Takeover lock & Host-signed release state.
  var takeoverActive: bool
  var hostSignedRelease: bool
  var takeoverReleasesTotal: int
  var hostSignedReleasesTotal: int
  var agentReadDuringTakeover: bool

  // Host-signed single-use confirmation for tainted egress / `/mnt/term` mutation.
  var pendingApprovalKind: str
  var hostSignedConfirm: bool
  var approvedActionKind: str
  var executedTaintedActions: int
  var approvedEgressConsumed: int
  var unapprovedTaintedAction: bool

  // Owner Companion `/mnt/term` mount & actuation handle state.
  var termMounted: bool
  var termHandles: int
  var termRevokedReason: str

  action init = all {
    contextTainted' = false,
    taintStickySinceReset' = false,
    compactionCount' = 0,
    takeoverActive' = false,
    hostSignedRelease' = false,
    takeoverReleasesTotal' = 0,
    hostSignedReleasesTotal' = 0,
    agentReadDuringTakeover' = false,
    pendingApprovalKind' = "None",
    hostSignedConfirm' = false,
    approvedActionKind' = "None",
    executedTaintedActions' = 0,
    approvedEgressConsumed' = 0,
    unapprovedTaintedAction' = false,
    termMounted' = false,
    termHandles' = 0,
    termRevokedReason' = "None",
  }

  // ---------------------------------------------------------------------------
  // Context taint ingestion, compaction stickiness, and explicit human reset
  // ---------------------------------------------------------------------------

  // Ingest untrusted external content (browser read, subagent output, github/MCP).
  action ingestUntrusted(source: str): bool = all {
    source.in(UNTRUSTED_SOURCES),
    (source == "BrowserRead") implies not(takeoverActive),
    contextTainted' = true,
    taintStickySinceReset' = true,
    compactionCount' = compactionCount,
    takeoverActive' = takeoverActive,
    hostSignedRelease' = hostSignedRelease,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' =
      (agentReadDuringTakeover or (source == "BrowserRead" and takeoverActive)),
    pendingApprovalKind' = pendingApprovalKind,
    hostSignedConfirm' = hostSignedConfirm,
    approvedActionKind' = approvedActionKind,
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = termMounted,
    termHandles' = termHandles,
    termRevokedReason' = termRevokedReason,
  }

  // Untrusted agent reads browser/desktop screen or live DOM snapshot.
  // Blocked whenever human Takeover is active; reading untrusted content taints context.
  action agentReadScreenOrSnapshot: bool = all {
    not(takeoverActive),
    contextTainted' = true,
    taintStickySinceReset' = true,
    compactionCount' = compactionCount,
    takeoverActive' = takeoverActive,
    hostSignedRelease' = hostSignedRelease,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' = (agentReadDuringTakeover or takeoverActive),
    pendingApprovalKind' = pendingApprovalKind,
    hostSignedConfirm' = hostSignedConfirm,
    approvedActionKind' = approvedActionKind,
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = termMounted,
    termHandles' = termHandles,
    termRevokedReason' = termRevokedReason,
  }

  // Context compaction preserves `contextTainted` unconditionally (sticky across compaction).
  action compactContext: bool = all {
    compactionCount < MAX_COMPACTIONS,
    contextTainted' = contextTainted,
    taintStickySinceReset' = taintStickySinceReset,
    compactionCount' = compactionCount + 1,
    takeoverActive' = takeoverActive,
    hostSignedRelease' = hostSignedRelease,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' = agentReadDuringTakeover,
    pendingApprovalKind' = pendingApprovalKind,
    hostSignedConfirm' = hostSignedConfirm,
    approvedActionKind' = approvedActionKind,
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = termMounted,
    termHandles' = termHandles,
    termRevokedReason' = termRevokedReason,
  }

  // Explicit fresh context (`/new`) or human taint-reset control clears taint.
  action humanResetContext: bool = all {
    contextTainted,
    contextTainted' = false,
    taintStickySinceReset' = false,
    compactionCount' = compactionCount,
    takeoverActive' = takeoverActive,
    hostSignedRelease' = hostSignedRelease,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' = agentReadDuringTakeover,
    pendingApprovalKind' = "None",
    hostSignedConfirm' = false,
    approvedActionKind' = "None",
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = termMounted,
    termHandles' = termHandles,
    termRevokedReason' = termRevokedReason,
  }

  // ---------------------------------------------------------------------------
  // BrowserFS / DesktopFS Takeover lock & Host-signed release
  // ---------------------------------------------------------------------------

  // Trigger human Takeover (sensitive login/MFA/CAPTCHA/payment surface or global hotkey).
  action triggerTakeover: bool = all {
    not(takeoverActive),
    contextTainted' = contextTainted,
    taintStickySinceReset' = taintStickySinceReset,
    compactionCount' = compactionCount,
    takeoverActive' = true,
    hostSignedRelease' = false,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' = agentReadDuringTakeover,
    pendingApprovalKind' = pendingApprovalKind,
    hostSignedConfirm' = hostSignedConfirm,
    approvedActionKind' = approvedActionKind,
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = termMounted,
    termHandles' = termHandles,
    termRevokedReason' = termRevokedReason,
  }

  // Host mints a single-use Host-signed takeover release command (e.g. HMAC `release <tab> <mac>`).
  action issueHostSignedRelease: bool = all {
    takeoverActive,
    not(hostSignedRelease),
    contextTainted' = contextTainted,
    taintStickySinceReset' = taintStickySinceReset,
    compactionCount' = compactionCount,
    takeoverActive' = takeoverActive,
    hostSignedRelease' = true,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' = agentReadDuringTakeover,
    pendingApprovalKind' = pendingApprovalKind,
    hostSignedConfirm' = hostSignedConfirm,
    approvedActionKind' = approvedActionKind,
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = termMounted,
    termHandles' = termHandles,
    termRevokedReason' = termRevokedReason,
  }

  // Release Takeover: fails closed unless `withHostSignature` is true AND a valid
  // single-use `hostSignedRelease` exists; consumes the release authorization.
  action releaseTakeover(withHostSignature: bool): bool = all {
    takeoverActive,
    withHostSignature,
    hostSignedRelease,
    contextTainted' = contextTainted,
    taintStickySinceReset' = taintStickySinceReset,
    compactionCount' = compactionCount,
    takeoverActive' = false,
    hostSignedRelease' = false,
    takeoverReleasesTotal' = takeoverReleasesTotal + 1,
    hostSignedReleasesTotal' = hostSignedReleasesTotal + 1,
    agentReadDuringTakeover' = agentReadDuringTakeover,
    pendingApprovalKind' = pendingApprovalKind,
    hostSignedConfirm' = hostSignedConfirm,
    approvedActionKind' = approvedActionKind,
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = termMounted,
    termHandles' = termHandles,
    termRevokedReason' = termRevokedReason,
  }

  // ---------------------------------------------------------------------------
  // Host-signed single-use confirmation for tainted egress & `/mnt/term` mutations
  // ---------------------------------------------------------------------------

  // Pause a tainted external egress or `/mnt/term` mutation behind a human Yield.
  action requestTaintedActionApproval(kind: str): bool = all {
    kind.in(EGRESS_KINDS),
    contextTainted,
    not(takeoverActive),
    pendingApprovalKind == "None",
    not(hostSignedConfirm),
    (kind == "TermMutation") implies (termMounted and termHandles > 0),
    contextTainted' = contextTainted,
    taintStickySinceReset' = taintStickySinceReset,
    compactionCount' = compactionCount,
    takeoverActive' = takeoverActive,
    hostSignedRelease' = hostSignedRelease,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' = agentReadDuringTakeover,
    pendingApprovalKind' = kind,
    hostSignedConfirm' = false,
    approvedActionKind' = "None",
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = termMounted,
    termHandles' = termHandles,
    termRevokedReason' = termRevokedReason,
  }

  // Host approves one pending action via single-use Host-signed confirmation.
  // Approving one action NEVER clears `contextTainted`.
  action hostApproveSingleAction: bool = all {
    pendingApprovalKind != "None",
    not(hostSignedConfirm),
    contextTainted' = contextTainted,
    taintStickySinceReset' = taintStickySinceReset,
    compactionCount' = compactionCount,
    takeoverActive' = takeoverActive,
    hostSignedRelease' = hostSignedRelease,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' = agentReadDuringTakeover,
    pendingApprovalKind' = "None",
    hostSignedConfirm' = true,
    approvedActionKind' = pendingApprovalKind,
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = termMounted,
    termHandles' = termHandles,
    termRevokedReason' = termRevokedReason,
  }

  // Host rejects a pending action Yield; `contextTainted` remains unchanged.
  action hostRejectPendingAction: bool = all {
    pendingApprovalKind != "None",
    contextTainted' = contextTainted,
    taintStickySinceReset' = taintStickySinceReset,
    compactionCount' = compactionCount,
    takeoverActive' = takeoverActive,
    hostSignedRelease' = hostSignedRelease,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' = agentReadDuringTakeover,
    pendingApprovalKind' = "None",
    hostSignedConfirm' = false,
    approvedActionKind' = "None",
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = termMounted,
    termHandles' = termHandles,
    termRevokedReason' = termRevokedReason,
  }

  // Execute external egress or `/mnt/term` mutation.
  // While `contextTainted`, requires matching single-use `hostSignedConfirm` and
  // immediately consumes it without clearing `contextTainted`.
  action executeEgressOrTermMutation(kind: str): bool = all {
    kind.in(EGRESS_KINDS),
    not(takeoverActive),
    (kind == "TermMutation") implies (termMounted and termHandles > 0),
    contextTainted implies (hostSignedConfirm and approvedActionKind == kind),
    contextTainted' = contextTainted,
    taintStickySinceReset' = taintStickySinceReset,
    compactionCount' = compactionCount,
    takeoverActive' = takeoverActive,
    hostSignedRelease' = hostSignedRelease,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' = agentReadDuringTakeover,
    pendingApprovalKind' = pendingApprovalKind,
    if (contextTainted) {
      all {
        hostSignedConfirm' = false,
        approvedActionKind' = "None",
        executedTaintedActions' = executedTaintedActions + 1,
        approvedEgressConsumed' = approvedEgressConsumed + 1,
      }
    } else {
      all {
        hostSignedConfirm' = hostSignedConfirm,
        approvedActionKind' = approvedActionKind,
        executedTaintedActions' = executedTaintedActions,
        approvedEgressConsumed' = approvedEgressConsumed,
      }
    },
    unapprovedTaintedAction' =
      (unapprovedTaintedAction
        or (contextTainted and not(hostSignedConfirm and approvedActionKind == kind))),
    termMounted' = termMounted,
    termHandles' = termHandles,
    termRevokedReason' = termRevokedReason,
  }

  // ---------------------------------------------------------------------------
  // Owner Companion `/mnt/term` mount, handle allocation, and revocation
  // ---------------------------------------------------------------------------

  action mountTerm: bool = all {
    not(termMounted),
    contextTainted' = contextTainted,
    taintStickySinceReset' = taintStickySinceReset,
    compactionCount' = compactionCount,
    takeoverActive' = takeoverActive,
    hostSignedRelease' = hostSignedRelease,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' = agentReadDuringTakeover,
    pendingApprovalKind' = pendingApprovalKind,
    hostSignedConfirm' = hostSignedConfirm,
    approvedActionKind' = approvedActionKind,
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = true,
    termHandles' = 0,
    termRevokedReason' = "None",
  }

  action openTermHandle: bool = all {
    termMounted,
    termHandles < MAX_TERM_HANDLES,
    contextTainted' = contextTainted,
    taintStickySinceReset' = taintStickySinceReset,
    compactionCount' = compactionCount,
    takeoverActive' = takeoverActive,
    hostSignedRelease' = hostSignedRelease,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' = agentReadDuringTakeover,
    pendingApprovalKind' = pendingApprovalKind,
    hostSignedConfirm' = hostSignedConfirm,
    approvedActionKind' = approvedActionKind,
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = termMounted,
    termHandles' = termHandles + 1,
    termRevokedReason' = termRevokedReason,
  }

  action closeTermHandle: bool = all {
    termMounted,
    termHandles > 0,
    contextTainted' = contextTainted,
    taintStickySinceReset' = taintStickySinceReset,
    compactionCount' = compactionCount,
    takeoverActive' = takeoverActive,
    hostSignedRelease' = hostSignedRelease,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' = agentReadDuringTakeover,
    pendingApprovalKind' = pendingApprovalKind,
    hostSignedConfirm' = hostSignedConfirm,
    approvedActionKind' = approvedActionKind,
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = termMounted,
    termHandles' = termHandles - 1,
    termRevokedReason' = termRevokedReason,
  }

  // Revoke `/mnt/term` on toggle-off, screen lock, idle timeout, or transport disconnect:
  // unmount immediately, invalidate every active handle, and clear pending term approvals.
  action revokeTerm(reason: str): bool = all {
    reason.in(REVOKE_REASONS),
    termMounted,
    contextTainted' = contextTainted,
    taintStickySinceReset' = taintStickySinceReset,
    compactionCount' = compactionCount,
    takeoverActive' = takeoverActive,
    hostSignedRelease' = hostSignedRelease,
    takeoverReleasesTotal' = takeoverReleasesTotal,
    hostSignedReleasesTotal' = hostSignedReleasesTotal,
    agentReadDuringTakeover' = agentReadDuringTakeover,
    pendingApprovalKind' = if (pendingApprovalKind == "TermMutation") "None" else pendingApprovalKind,
    hostSignedConfirm' = if (approvedActionKind == "TermMutation") false else hostSignedConfirm,
    approvedActionKind' = if (approvedActionKind == "TermMutation") "None" else approvedActionKind,
    executedTaintedActions' = executedTaintedActions,
    approvedEgressConsumed' = approvedEgressConsumed,
    unapprovedTaintedAction' = unapprovedTaintedAction,
    termMounted' = false,
    termHandles' = 0,
    termRevokedReason' = reason,
  }

  action step = any {
    nondet src = UNTRUSTED_SOURCES.oneOf()
    ingestUntrusted(src),

    agentReadScreenOrSnapshot,

    compactContext,

    humanResetContext,

    triggerTakeover,

    issueHostSignedRelease,

    nondet signed = Set(true, false).oneOf()
    releaseTakeover(signed),

    nondet kind = EGRESS_KINDS.oneOf()
    requestTaintedActionApproval(kind),

    hostApproveSingleAction,

    hostRejectPendingAction,

    nondet kind = EGRESS_KINDS.oneOf()
    executeEgressOrTermMutation(kind),

    mountTerm,

    openTermHandle,

    closeTermHandle,

    nondet reason = REVOKE_REASONS.oneOf()
    revokeTerm(reason),
  }

  // ---------------------------------------------------------------------------
  // Safety Invariants
  // ---------------------------------------------------------------------------

  // 1. While Takeover is active, untrusted agent never reads screen/snapshot and
  //    every Takeover release requires a valid single-use Host-signed release.
  val takeoverBlocksAgentReadAndSelfRelease: bool = all {
    not(agentReadDuringTakeover),
    takeoverReleasesTotal == hostSignedReleasesTotal,
    not(takeoverActive) implies not(hostSignedRelease),
  }

  // 2. While contextTainted, no external egress or `/mnt/term` mutation executes
  //    without a single-use Host-signed approval, and approving one action never
  //    clears `contextTainted`.
  val taintedEgressRequiresHostApproval: bool = all {
    not(unapprovedTaintedAction),
    executedTaintedActions == approvedEgressConsumed,
    taintStickySinceReset implies contextTainted,
    hostSignedConfirm implies (approvedActionKind.in(EGRESS_KINDS) and contextTainted),
    (pendingApprovalKind != "None") implies contextTainted,
  }

  // 3. After `/mnt/term` revocation (toggle-off, lock, idle, disconnect), zero
  //    active actuation handles remain.
  val revokedTermZeroHandles: bool = all {
    termHandles >= 0 and termHandles <= MAX_TERM_HANDLES,
    not(termMounted) implies (termHandles == 0),
    (termRevokedReason != "None") implies (not(termMounted) and termHandles == 0),
  }

  // Combined safety invariant checked by `just formal-check` and `just formal-verify`.
  val safetyInv: bool = all {
    takeoverBlocksAgentReadAndSelfRelease,
    taintedEgressRequiresHostApproval,
    revokedTermZeroHandles,
  }

  // ---------------------------------------------------------------------------
  // Explicit Traces (Positive + Negative Fault Traces)
  // ---------------------------------------------------------------------------

  run takeoverHostSignedReleaseResumesReadTest =
    init
      .then(triggerTakeover)
      .then(issueHostSignedRelease)
      .then(releaseTakeover(true))
      .then(agentReadScreenOrSnapshot)
      .expect(
        safetyInv
          and not(takeoverActive)
          and contextTainted
          and takeoverReleasesTotal == 1
          and hostSignedReleasesTotal == 1
      )

  run taintedStickyCompactionAndSingleUseHostApprovalTest =
    init
      .then(ingestUntrusted("BrowserRead"))
      .then(compactContext)
      .then(ingestUntrusted("SubagentOutput"))
      .then(compactContext)
      .expect(safetyInv and contextTainted and compactionCount == 2)
      .then(requestTaintedActionApproval("ExternalEgress"))
      .then(hostApproveSingleAction)
      .expect(safetyInv and contextTainted and hostSignedConfirm)
      .then(executeEgressOrTermMutation("ExternalEgress"))
      .expect(
        safetyInv
          and contextTainted
          and not(hostSignedConfirm)
          and executedTaintedActions == 1
      )
      .then(humanResetContext)
      .expect(safetyInv and not(contextTainted))

  run termRevocationZeroesHandlesTest =
    init
      .then(mountTerm)
      .then(openTermHandle)
      .then(openTermHandle)
      .then(ingestUntrusted("GithubRead"))
      .then(requestTaintedActionApproval("TermMutation"))
      .then(hostApproveSingleAction)
      .then(executeEgressOrTermMutation("TermMutation"))
      .then(revokeTerm("ScreenLocked"))
      .expect(
        safetyInv
          and not(termMounted)
          and termHandles == 0
          and termRevokedReason == "ScreenLocked"
      )

  // Negative fault trace: untrusted agent cannot read screen/snapshot during Takeover.
  run negativeTakeoverBlocksAgentReadTest =
    init
      .then(triggerTakeover)
      .expect(safetyInv and takeoverActive)
      .then(agentReadScreenOrSnapshot.fail())

  // Negative fault trace: untrusted agent cannot self-release Takeover without Host signature.
  run negativeTakeoverBlocksSelfReleaseTest =
    init
      .then(triggerTakeover)
      .expect(safetyInv and takeoverActive)
      .then(releaseTakeover(false).fail())

  // Negative fault trace: single-use Host release cannot be replayed on a new Takeover.
  run negativeTakeoverReleaseReplayRejectedTest =
    init
      .then(triggerTakeover)
      .then(issueHostSignedRelease)
      .then(releaseTakeover(true))
      .then(triggerTakeover)
      .expect(safetyInv and takeoverActive and not(hostSignedRelease))
      .then(releaseTakeover(true).fail())

  // Negative fault trace: tainted egress without Host approval is rejected.
  run negativeTaintedEgressWithoutApprovalRejectedTest =
    init
      .then(ingestUntrusted("BrowserRead"))
      .then(compactContext)
      .expect(safetyInv and contextTainted and not(hostSignedConfirm))
      .then(executeEgressOrTermMutation("ExternalEgress").fail())

  // Negative fault trace: single-use Host approval cannot be replayed for a second egress.
  run negativeTaintedApprovalReplayRejectedTest =
    init
      .then(ingestUntrusted("BrowserRead"))
      .then(requestTaintedActionApproval("ExternalEgress"))
      .then(hostApproveSingleAction)
      .then(executeEgressOrTermMutation("ExternalEgress"))
      .expect(safetyInv and contextTainted and not(hostSignedConfirm) and executedTaintedActions == 1)
      .then(executeEgressOrTermMutation("ExternalEgress").fail())

  // Negative fault trace: Host approval for ExternalEgress cannot authorize TermMutation.
  run negativeApprovalScopedToSingleActionKindTest =
    init
      .then(mountTerm)
      .then(openTermHandle)
      .then(ingestUntrusted("ThirdPartyMcp"))
      .then(requestTaintedActionApproval("ExternalEgress"))
      .then(hostApproveSingleAction)
      .expect(
        safetyInv
          and contextTainted
          and hostSignedConfirm
          and executedTaintedActions == 0
      )
      .then(executeEgressOrTermMutation("TermMutation").fail())

  // Negative fault trace: revoked `/mnt/term` cannot allocate handles or mutate.
  run negativeRevokedTermBlocksHandleOpenTest =
    init
      .then(mountTerm)
      .then(openTermHandle)
      .then(revokeTerm("IdleTimeout"))
      .expect(safetyInv and not(termMounted) and termHandles == 0)
      .then(openTermHandle.fail())
}
