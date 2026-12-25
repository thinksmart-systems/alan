// Formal state-machine specification of Alan's remote pairing role binding,
// Remote Attachment Lease lifecycle, open-fid/write teardown on revocation,
// and `/agent` human-only Yield authority
// (crates/os-host/src/remote_iroh/{pairing,transport}.rs,
//  crates/service-manager/src/remote_access/{mod,file_server,agent_guard}.rs).
//
// `just formal-check` typechecks, runs explicit positive/negative traces, and
// samples traces through 50 steps.
// `just formal-verify` checks every trace through four transitions with Apalache
// (Java 21). This is bounded model checking, not a proof about the Rust runtime.

module remote_delegation {
  // Small finite domains for bounded model checking and simulation.
  pure val ROLES: Set[str] = Set("Standard", "OwnerMobile", "OwnerCompanion")
  pure val PEERS: Set[int] = Set(1, 2)
  pure val TOKENS: Set[int] = Set(1, 2)
  pure val LEASES: Set[int] = Set(1, 2)
  pure val YIELDS: Set[int] = Set(1, 2)
  pure val MAX_OPEN_FIDS: int = 2
  pure val NO_PEER: int = 0
  pure val NO_TOKEN: int = 0
  pure val NO_LEASE: int = 0

  // Host-issued single-use pairing token bound strictly to `allowedRole`.
  // status in { "Unused", "Issued", "Consumed", "Expired" }
  type TokenEntry = {
    status: str,
    allowedRole: str,
  }

  // Host Store peer allowlist entry.
  // status in { "Unpaired", "Allowed", "Revoked" }
  type PeerEntry = {
    status: str,
    role: str,
    admittedByToken: int,
    admittedRole: str,
  }

  // Remote Attachment Lease entry.
  // status in { "Free", "Pending", "Active", "Detached", "Expired", "Revoked" }
  type LeaseEntry = {
    status: str,
    peerId: int,
    role: str,
    streamOpen: bool,
    openFids: int,
    bufferedWrites: int,
    committedWrites: int,
  }

  // Pending `/agent/root/requests/<id>` Yield entry.
  // status in { "Pending", "Resolved" }
  type YieldEntry = {
    humanOnly: bool,
    status: str,
    resolvedByLease: int,
    resolvedByRole: str,
  }

  var tokens: int -> TokenEntry
  var peers: int -> PeerEntry
  var leases: int -> LeaseEntry
  var yields: int -> YieldEntry

  // Ghost history variables for revocation and monotonicity invariants.
  var revokedPeers: Set[int]
  var everTerminalLeases: Set[int]
  var recordedTerminalStatus: int -> str

  action init = all {
    tokens' = TOKENS.mapBy(_ => { status: "Unused", allowedRole: "None" }),
    peers' = PEERS.mapBy(_ => {
      status: "Unpaired",
      role: "None",
      admittedByToken: NO_TOKEN,
      admittedRole: "None",
    }),
    leases' = LEASES.mapBy(_ => {
      status: "Free",
      peerId: NO_PEER,
      role: "None",
      streamOpen: false,
      openFids: 0,
      bufferedWrites: 0,
      committedWrites: 0,
    }),
    // Yield 1 is a human-only approval/mount grant; Yield 2 is ordinary structured input.
    yields' = YIELDS.mapBy(y => {
      humanOnly: y == 1,
      status: "Pending",
      resolvedByLease: NO_LEASE,
      resolvedByRole: "None",
    }),
    revokedPeers' = Set(),
    everTerminalLeases' = Set(),
    recordedTerminalStatus' = LEASES.mapBy(_ => "None"),
  }

  // ---------------------------------------------------------------------------
  // Host-bound pairing tokens and peer allowlist (remote_iroh/pairing.rs)
  // ---------------------------------------------------------------------------

  // Host issues a single-use pairing token strictly bound to `allowedRole`.
  action issuePairingToken(tok: int, allowedRole: str): bool = all {
    tok.in(TOKENS),
    allowedRole.in(ROLES),
    tokens.get(tok).status == "Unused",
    tokens' = tokens.set(tok, { status: "Issued", allowedRole: allowedRole }),
    peers' = peers,
    leases' = leases,
    yields' = yields,
    revokedPeers' = revokedPeers,
    everTerminalLeases' = everTerminalLeases,
    recordedTerminalStatus' = recordedTerminalStatus,
  }

  // Unconsumed pairing token expires before use.
  action expirePairingToken(tok: int): bool = all {
    tok.in(TOKENS),
    tokens.get(tok).status == "Issued",
    tokens' = tokens.set(tok, {
      status: "Expired",
      allowedRole: tokens.get(tok).allowedRole,
    }),
    peers' = peers,
    leases' = leases,
    yields' = yields,
    revokedPeers' = revokedPeers,
    everTerminalLeases' = everTerminalLeases,
    recordedTerminalStatus' = recordedTerminalStatus,
  }

  // Admit a peer when the requested role matches the host-bound token role.
  action pairPeer(peerId: int, tok: int, requestedRole: str): bool = all {
    peerId.in(PEERS),
    tok.in(TOKENS),
    requestedRole.in(ROLES),
    tokens.get(tok).status == "Issued",
    peers.get(peerId).status == "Unpaired",
    requestedRole == tokens.get(tok).allowedRole,
    val boundRole = tokens.get(tok).allowedRole
    all {
      tokens' = tokens.set(tok, { status: "Consumed", allowedRole: boundRole }),
      peers' = peers.set(peerId, {
        status: "Allowed",
        role: boundRole,
        admittedByToken: tok,
        admittedRole: boundRole,
      }),
    },
    leases' = leases,
    yields' = yields,
    revokedPeers' = revokedPeers,
    everTerminalLeases' = everTerminalLeases,
    recordedTerminalStatus' = recordedTerminalStatus,
  }

  // Reject a client role-escalation attempt: consume the single-use token without
  // inserting the peer into the allowlist (mirrors transport.rs handle_pairing_connection).
  action rejectMismatchedRolePairing(peerId: int, tok: int, requestedRole: str): bool = all {
    peerId.in(PEERS),
    tok.in(TOKENS),
    requestedRole.in(ROLES),
    tokens.get(tok).status == "Issued",
    peers.get(peerId).status == "Unpaired",
    requestedRole != tokens.get(tok).allowedRole,
    tokens' = tokens.set(tok, {
      status: "Consumed",
      allowedRole: tokens.get(tok).allowedRole,
    }),
    peers' = peers,
    leases' = leases,
    yields' = yields,
    revokedPeers' = revokedPeers,
    everTerminalLeases' = everTerminalLeases,
    recordedTerminalStatus' = recordedTerminalStatus,
  }

  // ---------------------------------------------------------------------------
  // Remote Attachment Lease lifecycle & fid accounting (remote_access/mod.rs)
  // ---------------------------------------------------------------------------

  // Stage a Pending bootstrap lease for an Allowed peer.
  action beginBootstrapLease(leaseId: int, peerId: int): bool = all {
    leaseId.in(LEASES),
    peerId.in(PEERS),
    leases.get(leaseId).status == "Free",
    not(leaseId.in(everTerminalLeases)),
    peers.get(peerId).status == "Allowed",
    leases' = leases.set(leaseId, {
      status: "Pending",
      peerId: peerId,
      role: peers.get(peerId).role,
      streamOpen: false,
      openFids: 0,
      bufferedWrites: 0,
      committedWrites: 0,
    }),
    tokens' = tokens,
    peers' = peers,
    yields' = yields,
    revokedPeers' = revokedPeers,
    everTerminalLeases' = everTerminalLeases,
    recordedTerminalStatus' = recordedTerminalStatus,
  }

  // Complete handoff and attach a live aP stream (Pending -> Active).
  action activateLease(leaseId: int): bool = all {
    leaseId.in(LEASES),
    leases.get(leaseId).status == "Pending",
    not(leaseId.in(everTerminalLeases)),
    val lease = leases.get(leaseId)
    all {
      lease.peerId.in(PEERS),
      peers.get(lease.peerId).status == "Allowed",
      leases' = leases.set(leaseId, {
        status: "Active",
        peerId: lease.peerId,
        role: lease.role,
        streamOpen: true,
        openFids: 0,
        bufferedWrites: 0,
        committedWrites: lease.committedWrites,
      }),
      tokens' = tokens,
      peers' = peers,
      yields' = yields,
      revokedPeers' = revokedPeers,
      everTerminalLeases' = everTerminalLeases,
      recordedTerminalStatus' = recordedTerminalStatus,
    }
  }

  // Detach an active lease on transport EOF: clunk all open fids and drop
  // uncommitted buffered writes without committing them (Active -> Detached).
  action detachLease(leaseId: int): bool = all {
    leaseId.in(LEASES),
    leases.get(leaseId).status == "Active",
    val lease = leases.get(leaseId)
    all {
      leases' = leases.set(leaseId, {
        status: "Detached",
        peerId: lease.peerId,
        role: lease.role,
        streamOpen: false,
        openFids: 0,
        bufferedWrites: 0,
        committedWrites: lease.committedWrites,
      }),
      tokens' = tokens,
      peers' = peers,
      yields' = yields,
      revokedPeers' = revokedPeers,
      everTerminalLeases' = everTerminalLeases,
      recordedTerminalStatus' = recordedTerminalStatus,
    }
  }

  // Reattach a Detached lease while its peer remains Allowed (Detached -> Active).
  action reattachLease(leaseId: int): bool = all {
    leaseId.in(LEASES),
    leases.get(leaseId).status == "Detached",
    not(leaseId.in(everTerminalLeases)),
    val lease = leases.get(leaseId)
    all {
      lease.peerId.in(PEERS),
      peers.get(lease.peerId).status == "Allowed",
      leases' = leases.set(leaseId, {
        status: "Active",
        peerId: lease.peerId,
        role: lease.role,
        streamOpen: true,
        openFids: 0,
        bufferedWrites: 0,
        committedWrites: lease.committedWrites,
      }),
      tokens' = tokens,
      peers' = peers,
      yields' = yields,
      revokedPeers' = revokedPeers,
      everTerminalLeases' = everTerminalLeases,
      recordedTerminalStatus' = recordedTerminalStatus,
    }
  }

  // Open a new fid on an Active lease stream.
  action openFid(leaseId: int): bool = all {
    leaseId.in(LEASES),
    leases.get(leaseId).status == "Active",
    leases.get(leaseId).streamOpen,
    leases.get(leaseId).openFids < MAX_OPEN_FIDS,
    val lease = leases.get(leaseId)
    all {
      lease.peerId.in(PEERS),
      peers.get(lease.peerId).status == "Allowed",
      leases' = leases.set(leaseId, {
        status: lease.status,
        peerId: lease.peerId,
        role: lease.role,
        streamOpen: lease.streamOpen,
        openFids: lease.openFids + 1,
        bufferedWrites: lease.bufferedWrites,
        committedWrites: lease.committedWrites,
      }),
      tokens' = tokens,
      peers' = peers,
      yields' = yields,
      revokedPeers' = revokedPeers,
      everTerminalLeases' = everTerminalLeases,
      recordedTerminalStatus' = recordedTerminalStatus,
    }
  }

  // Stage an uncommitted buffered write on an open fid (commit-on-clunk).
  action bufferWrite(leaseId: int): bool = all {
    leaseId.in(LEASES),
    leases.get(leaseId).status == "Active",
    leases.get(leaseId).streamOpen,
    leases.get(leaseId).openFids > 0,
    leases.get(leaseId).bufferedWrites < leases.get(leaseId).openFids,
    val lease = leases.get(leaseId)
    all {
      lease.peerId.in(PEERS),
      peers.get(lease.peerId).status == "Allowed",
      leases' = leases.set(leaseId, {
        status: lease.status,
        peerId: lease.peerId,
        role: lease.role,
        streamOpen: lease.streamOpen,
        openFids: lease.openFids,
        bufferedWrites: lease.bufferedWrites + 1,
        committedWrites: lease.committedWrites,
      }),
      tokens' = tokens,
      peers' = peers,
      yields' = yields,
      revokedPeers' = revokedPeers,
      everTerminalLeases' = everTerminalLeases,
      recordedTerminalStatus' = recordedTerminalStatus,
    }
  }

  // Clean clunk commits one buffered write and releases its fid.
  action clunkCommitWrite(leaseId: int): bool = all {
    leaseId.in(LEASES),
    leases.get(leaseId).status == "Active",
    leases.get(leaseId).streamOpen,
    leases.get(leaseId).openFids > 0,
    leases.get(leaseId).bufferedWrites > 0,
    val lease = leases.get(leaseId)
    all {
      lease.peerId.in(PEERS),
      peers.get(lease.peerId).status == "Allowed",
      leases' = leases.set(leaseId, {
        status: lease.status,
        peerId: lease.peerId,
        role: lease.role,
        streamOpen: lease.streamOpen,
        openFids: lease.openFids - 1,
        bufferedWrites: lease.bufferedWrites - 1,
        committedWrites: lease.committedWrites + 1,
      }),
      tokens' = tokens,
      peers' = peers,
      yields' = yields,
      revokedPeers' = revokedPeers,
      everTerminalLeases' = everTerminalLeases,
      recordedTerminalStatus' = recordedTerminalStatus,
    }
  }

  // Clean clunk of an open fid with no buffered write.
  action clunkIdleFid(leaseId: int): bool = all {
    leaseId.in(LEASES),
    leases.get(leaseId).status == "Active",
    leases.get(leaseId).streamOpen,
    leases.get(leaseId).openFids > leases.get(leaseId).bufferedWrites,
    val lease = leases.get(leaseId)
    all {
      leases' = leases.set(leaseId, {
        status: lease.status,
        peerId: lease.peerId,
        role: lease.role,
        streamOpen: lease.streamOpen,
        openFids: lease.openFids - 1,
        bufferedWrites: lease.bufferedWrites,
        committedWrites: lease.committedWrites,
      }),
      tokens' = tokens,
      peers' = peers,
      yields' = yields,
      revokedPeers' = revokedPeers,
      everTerminalLeases' = everTerminalLeases,
      recordedTerminalStatus' = recordedTerminalStatus,
    }
  }

  // Resolve a pending `/agent` Yield; human-only Yields require `OwnerMobile`.
  action resolveYield(leaseId: int, yieldId: int): bool = all {
    leaseId.in(LEASES),
    yieldId.in(YIELDS),
    leases.get(leaseId).status == "Active",
    leases.get(leaseId).streamOpen,
    yields.get(yieldId).status == "Pending",
    val lease = leases.get(leaseId)
    val req = yields.get(yieldId)
    all {
      lease.peerId.in(PEERS),
      peers.get(lease.peerId).status == "Allowed",
      req.humanOnly implies (lease.role == "OwnerMobile"),
      yields' = yields.set(yieldId, {
        humanOnly: req.humanOnly,
        status: "Resolved",
        resolvedByLease: leaseId,
        resolvedByRole: lease.role,
      }),
      tokens' = tokens,
      peers' = peers,
      leases' = leases,
      revokedPeers' = revokedPeers,
      everTerminalLeases' = everTerminalLeases,
      recordedTerminalStatus' = recordedTerminalStatus,
    }
  }

  // Expire a due lease (Pending|Active|Detached -> Expired) and tear down open fids.
  action expireLease(leaseId: int): bool = all {
    leaseId.in(LEASES),
    leases.get(leaseId).status.in(Set("Pending", "Active", "Detached")),
    val lease = leases.get(leaseId)
    all {
      leases' = leases.set(leaseId, {
        status: "Expired",
        peerId: lease.peerId,
        role: lease.role,
        streamOpen: false,
        openFids: 0,
        bufferedWrites: 0,
        committedWrites: lease.committedWrites,
      }),
      everTerminalLeases' = everTerminalLeases.union(Set(leaseId)),
      recordedTerminalStatus' = recordedTerminalStatus.set(leaseId, "Expired"),
    },
    tokens' = tokens,
    peers' = peers,
    yields' = yields,
    revokedPeers' = revokedPeers,
  }

  // Revoke a single lease (Pending|Active|Detached -> Revoked) and discard buffered writes.
  action revokeLease(leaseId: int): bool = all {
    leaseId.in(LEASES),
    leases.get(leaseId).status.in(Set("Pending", "Active", "Detached")),
    val lease = leases.get(leaseId)
    all {
      leases' = leases.set(leaseId, {
        status: "Revoked",
        peerId: lease.peerId,
        role: lease.role,
        streamOpen: false,
        openFids: 0,
        bufferedWrites: 0,
        committedWrites: lease.committedWrites,
      }),
      everTerminalLeases' = everTerminalLeases.union(Set(leaseId)),
      recordedTerminalStatus' = recordedTerminalStatus.set(leaseId, "Revoked"),
    },
    tokens' = tokens,
    peers' = peers,
    yields' = yields,
    revokedPeers' = revokedPeers,
  }

  // Revoke a paired peer: mark peer Revoked, revoke every non-terminal lease for
  // that peer, close its streams, zero all open fids, and abort buffered writes.
  action revokePeer(peerId: int): bool = all {
    peerId.in(PEERS),
    peers.get(peerId).status == "Allowed",
    val newlyRevoked = LEASES.filter(l =>
      leases.get(l).peerId == peerId
        and leases.get(l).status.in(Set("Pending", "Active", "Detached"))
    )
    all {
      peers' = peers.set(peerId, {
        status: "Revoked",
        role: peers.get(peerId).role,
        admittedByToken: peers.get(peerId).admittedByToken,
        admittedRole: peers.get(peerId).admittedRole,
      }),
      revokedPeers' = revokedPeers.union(Set(peerId)),
      leases' = LEASES.mapBy(l =>
        if (l.in(newlyRevoked)) {
          {
            status: "Revoked",
            peerId: leases.get(l).peerId,
            role: leases.get(l).role,
            streamOpen: false,
            openFids: 0,
            bufferedWrites: 0,
            committedWrites: leases.get(l).committedWrites,
          }
        } else {
          leases.get(l)
        }
      ),
      everTerminalLeases' = everTerminalLeases.union(newlyRevoked),
      recordedTerminalStatus' = LEASES.mapBy(l =>
        if (l.in(newlyRevoked)) {
          "Revoked"
        } else {
          recordedTerminalStatus.get(l)
        }
      ),
      tokens' = tokens,
      yields' = yields,
    }
  }

  // Stuttering step so finite-domain exhaustion (all tokens consumed/expired or
  // all peers revoked) never deadlocks bounded model checking or simulation.
  action stutter: bool = all {
    tokens' = tokens,
    peers' = peers,
    leases' = leases,
    yields' = yields,
    revokedPeers' = revokedPeers,
    everTerminalLeases' = everTerminalLeases,
    recordedTerminalStatus' = recordedTerminalStatus,
  }

  action step = any {
    nondet tok = TOKENS.oneOf()
    nondet role = ROLES.oneOf()
    issuePairingToken(tok, role),

    nondet tok = TOKENS.oneOf()
    expirePairingToken(tok),

    nondet peerId = PEERS.oneOf()
    nondet tok = TOKENS.oneOf()
    nondet role = ROLES.oneOf()
    pairPeer(peerId, tok, role),

    nondet peerId = PEERS.oneOf()
    nondet tok = TOKENS.oneOf()
    nondet role = ROLES.oneOf()
    rejectMismatchedRolePairing(peerId, tok, role),

    nondet leaseId = LEASES.oneOf()
    nondet peerId = PEERS.oneOf()
    beginBootstrapLease(leaseId, peerId),

    nondet leaseId = LEASES.oneOf()
    activateLease(leaseId),

    nondet leaseId = LEASES.oneOf()
    detachLease(leaseId),

    nondet leaseId = LEASES.oneOf()
    reattachLease(leaseId),

    nondet leaseId = LEASES.oneOf()
    openFid(leaseId),

    nondet leaseId = LEASES.oneOf()
    bufferWrite(leaseId),

    nondet leaseId = LEASES.oneOf()
    clunkCommitWrite(leaseId),

    nondet leaseId = LEASES.oneOf()
    clunkIdleFid(leaseId),

    nondet leaseId = LEASES.oneOf()
    nondet yieldId = YIELDS.oneOf()
    resolveYield(leaseId, yieldId),

    nondet leaseId = LEASES.oneOf()
    expireLease(leaseId),

    nondet leaseId = LEASES.oneOf()
    revokeLease(leaseId),

    nondet peerId = PEERS.oneOf()
    revokePeer(peerId),

    stutter,
  }

  // ---------------------------------------------------------------------------
  // Safety Invariants
  // ---------------------------------------------------------------------------

  // 1. Every paired peer's role equals the host-bound token role that admitted it,
  //    and every lease carries its owning peer's exact bound role.
  val noRoleEscalation: bool = all {
    PEERS.forall(p =>
      if (peers.get(p).status == "Unpaired") {
        peers.get(p).admittedByToken == NO_TOKEN
      } else if (peers.get(p).admittedByToken.in(TOKENS)) {
        all {
          tokens.get(peers.get(p).admittedByToken).status == "Consumed",
          peers.get(p).role == tokens.get(peers.get(p).admittedByToken).allowedRole,
          peers.get(p).role == peers.get(p).admittedRole,
        }
      } else {
        false
      }
    ),
    LEASES.forall(l =>
      if (leases.get(l).status == "Free") {
        leases.get(l).peerId == NO_PEER
      } else if (leases.get(l).peerId.in(PEERS)) {
        all {
          peers.get(leases.get(l).peerId).status != "Unpaired",
          leases.get(l).role == peers.get(leases.get(l).peerId).role,
        }
      } else {
        false
      }
    ),
  }

  // 2. No Standard or OwnerCompanion lease can ever resolve a human-only Yield.
  val onlyOwnerMobileResolvesHumanYield: bool =
    YIELDS.forall(y =>
      if (yields.get(y).humanOnly and yields.get(y).status == "Resolved") {
        if (yields.get(y).resolvedByLease.in(LEASES)) {
          all {
            yields.get(y).resolvedByRole == "OwnerMobile",
            leases.get(yields.get(y).resolvedByLease).role == "OwnerMobile",
          }
        } else {
          false
        }
      } else {
        true
      }
    )

  // 3. Once a peer is revoked, every lease for that peer is terminal (Revoked/Expired),
  //    has zero open fids, zero buffered writes, and no open stream.
  val revokedPeerZeroFids: bool = all {
    PEERS.forall(p =>
      p.in(revokedPeers) == (peers.get(p).status == "Revoked")
    ),
    LEASES.forall(l =>
      (leases.get(l).status != "Free" and leases.get(l).peerId.in(revokedPeers)) implies all {
        leases.get(l).status.in(Set("Revoked", "Expired")),
        not(leases.get(l).streamOpen),
        leases.get(l).openFids == 0,
        leases.get(l).bufferedWrites == 0,
      }
    ),
    LEASES.forall(l =>
      leases.get(l).status.in(Set("Revoked", "Expired")) implies all {
        not(leases.get(l).streamOpen),
        leases.get(l).openFids == 0,
        leases.get(l).bufferedWrites == 0,
      }
    ),
  }

  // 4. Revoked/expired leases remain terminal forever and never return to Active.
  val monotonicRevocation: bool = all {
    everTerminalLeases.forall(l =>
      leases.get(l).status == recordedTerminalStatus.get(l)
        and leases.get(l).status.in(Set("Expired", "Revoked"))
    ),
    LEASES.forall(l =>
      leases.get(l).status.in(Set("Expired", "Revoked")) implies l.in(everTerminalLeases)
    ),
  }

  // 5. Fid and stream accounting stay consistent across all lease states.
  val fidAccountingValid: bool =
    LEASES.forall(l => all {
      leases.get(l).openFids >= 0 and leases.get(l).openFids <= MAX_OPEN_FIDS,
      leases.get(l).bufferedWrites >= 0 and leases.get(l).bufferedWrites <= leases.get(l).openFids,
      not(leases.get(l).streamOpen) implies (
        leases.get(l).openFids == 0 and leases.get(l).bufferedWrites == 0
      ),
      leases.get(l).streamOpen implies (leases.get(l).status == "Active"),
    })

  // Combined safety invariant checked by `just formal-check` and `just formal-verify`.
  val safetyInv: bool = all {
    noRoleEscalation,
    onlyOwnerMobileResolvesHumanYield,
    revokedPeerZeroFids,
    monotonicRevocation,
    fidAccountingValid,
  }

  // ---------------------------------------------------------------------------
  // Explicit Traces (Positive + Negative Fault Traces)
  // ---------------------------------------------------------------------------

  run ownerMobilePairingAndHumanYieldTest =
    init
      .then(issuePairingToken(1, "OwnerMobile"))
      .then(pairPeer(1, 1, "OwnerMobile"))
      .then(beginBootstrapLease(1, 1))
      .then(activateLease(1))
      .then(openFid(1))
      .then(bufferWrite(1))
      .then(clunkCommitWrite(1))
      .then(resolveYield(1, 1))
      .expect(
        safetyInv
          and yields.get(1).status == "Resolved"
          and yields.get(1).resolvedByRole == "OwnerMobile"
          and leases.get(1).committedWrites == 1
          and leases.get(1).openFids == 0
      )

  run revokePeerDiscardsBufferedWritesAndClearsFidsTest =
    init
      .then(issuePairingToken(1, "Standard"))
      .then(pairPeer(1, 1, "Standard"))
      .then(beginBootstrapLease(1, 1))
      .then(activateLease(1))
      .then(openFid(1))
      .then(bufferWrite(1))
      .then(revokePeer(1))
      .expect(
        safetyInv
          and leases.get(1).status == "Revoked"
          and not(leases.get(1).streamOpen)
          and leases.get(1).openFids == 0
          and leases.get(1).bufferedWrites == 0
          and leases.get(1).committedWrites == 0
      )

  // Negative fault trace: revoked lease cannot commit buffered writes or reattach.
  run negativeRevokedLeaseCannotReattachTest =
    init
      .then(issuePairingToken(1, "Standard"))
      .then(pairPeer(1, 1, "Standard"))
      .then(beginBootstrapLease(1, 1))
      .then(activateLease(1))
      .then(openFid(1))
      .then(bufferWrite(1))
      .then(revokePeer(1))
      .expect(safetyInv and leases.get(1).status == "Revoked" and leases.get(1).openFids == 0)
      .then(reattachLease(1).fail())

  // Negative fault trace: revoked peer cannot open new streams or leases.
  run negativeRevokedPeerCannotBootstrapNewLeaseTest =
    init
      .then(issuePairingToken(1, "Standard"))
      .then(pairPeer(1, 1, "Standard"))
      .then(revokePeer(1))
      .expect(safetyInv and peers.get(1).status == "Revoked")
      .then(beginBootstrapLease(2, 1).fail())

  // Negative fault trace: client role escalation beyond token's allowedRole is rejected.
  run negativeRoleEscalationRejectedTest =
    init
      .then(issuePairingToken(1, "Standard"))
      .expect(safetyInv and tokens.get(1).status == "Issued")
      .then(pairPeer(1, 1, "OwnerMobile").fail())

  // Positive + Negative trace: rejected role mismatch consumes token so replay is rejected.
  run negativeMismatchedTokenConsumedNoReplayTest =
    init
      .then(issuePairingToken(1, "Standard"))
      .then(rejectMismatchedRolePairing(1, 1, "OwnerMobile"))
      .expect(
        safetyInv
          and peers.get(1).status == "Unpaired"
          and tokens.get(1).status == "Consumed"
      )
      .then(pairPeer(1, 1, "Standard").fail())

  // Negative fault trace: Standard lease cannot resolve a human-only Yield.
  run negativeStandardBlockedFromHumanYieldTest =
    init
      .then(issuePairingToken(1, "Standard"))
      .then(pairPeer(1, 1, "Standard"))
      .then(beginBootstrapLease(1, 1))
      .then(activateLease(1))
      .then(resolveYield(1, 2))
      .expect(
        safetyInv
          and yields.get(1).status == "Pending"
          and yields.get(2).status == "Resolved"
          and yields.get(2).resolvedByRole == "Standard"
      )
      .then(resolveYield(1, 1).fail())

  // Negative fault trace: OwnerCompanion lease cannot resolve a human-only Yield.
  run negativeOwnerCompanionBlockedFromHumanYieldTest =
    init
      .then(issuePairingToken(2, "OwnerCompanion"))
      .then(pairPeer(2, 2, "OwnerCompanion"))
      .then(beginBootstrapLease(2, 2))
      .then(activateLease(2))
      .expect(safetyInv and yields.get(1).status == "Pending")
      .then(resolveYield(2, 1).fail())

  // Negative fault trace: expired leases never return to Active.
  run negativeExpiredLeaseCannotReattachTest =
    init
      .then(issuePairingToken(1, "Standard"))
      .then(pairPeer(1, 1, "Standard"))
      .then(beginBootstrapLease(1, 1))
      .then(activateLease(1))
      .then(detachLease(1))
      .then(expireLease(1))
      .expect(safetyInv and leases.get(1).status == "Expired")
      .then(reattachLease(1).fail())
}
