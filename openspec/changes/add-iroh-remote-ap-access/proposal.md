# Zero-Account Remote `aP` Access over Iroh (M2)

## Why

[ADR-0028](../../../docs/adr/0028-remote-attachment-model.md) and
[`remote-access-service`](../../specs/remote-access-service/spec.md) already
define Alan's file-native remote boundary (`/srv/remote-access`, `handoff`,
`leases/`, and lineage revocation), but Alan has no shipped remote byte
transport or pairing flow. Once M1 (`consolidate-single-instance-host`)
establishes one canonical `alan9` instance per host, users need a zero-account,
end-to-end encrypted way to attach from another Mac (such as a MacBook Air
reaching a home or office Mac Studio) and later from iOS without standing up a
cloud account or state-sync backend.

## What Changes

- Implement `/srv/remote-access` inside the canonical `alan9` instance per
  `remote-access-service/spec.md` (`new/clone` -> `request`/`status`/`handoff`,
  `leases/` offset resumption, `/mnt/remote` provenance, and immediate lineage
  termination on peer revocation).
- Add a pure-Rust **Iroh** replaceable byte transport carrying raw `aP` streams
  over QUIC with TLS 1.3 + Ed25519 `NodeId` end-to-end encryption, automatic
  NAT hole-punching, and encrypted relay fallback (supporting both public Iroh
  relays and self-hosted stateless `iroh-relay` endpoints).
- Add zero-account QR / pairing-code mutual Ed25519 allowlisting stored in the
  local Host Store (`alan remote pair`, `alan remote peers`, `alan remote revoke`,
  and matching `Alan.app` Settings controls).
- Add explicit opt-in **Remote Reachability** mode on the host (acquiring an AC
  power sleep-prevention assertion and surfacing truthful online/offline state).
- Deliver Mac-to-Mac remote attachment via `alan attach --remote <peer>` and
  `Alan.app` remote attachment as the M2 verification surface.

## Capabilities

### Modified Capabilities

- `remote-access-service`: Add normative requirements for Iroh QUIC byte
  transport, zero-account QR/code mutual Ed25519 pairing, explicit host Remote
  Reachability, and Mac-to-Mac remote attachment.

## Impact

- Implements **M2** of [ADR-0072](../../../docs/adr/0072-single-instance-host-and-alan-anywhere.md).
- Entry dependency: depends on M1 (`consolidate-single-instance-host`) for a
  single canonical target instance on the destination host.
- Affects `crates/ap` (stream transport trait), a new remote-access service
  module in `crates/os-host`, `crates/alan` (`alan remote ...`, `alan attach --remote`),
  and `apps/alan-gui` (Remote Reachability toggle, QR pairing, remote attach).
- Prerequisite for M3 (`add-alan-anywhere-ios-nsh`).
