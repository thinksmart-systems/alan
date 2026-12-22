# Design: Zero-Account Remote `aP` Access over Iroh (M2)

## Context

`remote-access-service/spec.md` specifies that remote entry must occur strictly
through `aP` operations on `/srv/remote-access` and the handed-off namespace,
while byte delivery remains replaceable (ADR-0028 D11). Previous parked drafts
(`2026-11-19-add-alan-anywhere-mvp`) assumed an Alan Cloud account system,
device directory, and ticket server. [ADR-0072](../../../docs/adr/0072-single-instance-host-and-alan-anywhere.md)
replaces that heavy cloud prerequisite with zero-account peer-to-peer Iroh QUIC
transport and mutual Ed25519 key pairing.

## Goals / Non-Goals

**Goals:**
- Carry raw `aP` over Iroh QUIC streams with zero semantic HTTP/REST API.
- Pair devices with a single QR scan or pairing token (no cloud account).
- Survive Wi-Fi ⇄ cellular / NAT transitions using `leases/` and caller-held
  stream offsets without re-driving execution.
- Immediately terminate remote Process lineages when a peer is revoked.
- Verify real-world Mac-to-Mac attachment (`alan attach --remote` and `Alan.app`)
  across NAT and relay paths before building mobile UI.

**Non-Goals:**
- No Alan Cloud account system, device directory, or plaintext cloud relay.
- No iOS UI or APNs push bridge (owned by M3 `add-alan-anywhere-ios-nsh`).
- No implicit always-on remote exposure; Remote Reachability is strictly opt-in.

## Decisions

### 1. Replaceable Byte Transport (`iroh` -> `aP`)
- The host's Remote Access Service binds an `iroh::Endpoint` with a persistent
  Ed25519 host identity key stored in the Host Store (Keychain-backed on macOS)
  under a dedicated ALPN (`alan/ap/1`).
- Incoming QUIC connections are authenticated at the TLS layer by peer
  `NodeId` (Ed25519 public key) against the Host Store's paired-peer allowlist
  before exposing `/srv/remote-access`.
- Each accepted bidirectional QUIC stream carries ordinary `aP` framing. Relay
  URLs default to Iroh's public relays for zero-config bring-up and can be
  overridden in Host Store settings to point at self-hosted stateless
  `iroh-relay` servers.

### 2. Zero-Account Mutual Pairing & Revocation
- `alan remote pair` (and `Alan.app` Settings -> Remote) generates a short-lived
  (e.g., 5-minute), single-use pairing token / QR payload:
  `alan-pair-v1:<host_node_id>:<one_time_secret>:<relay_hint>`.
- The joining peer connects via Iroh using a dedicated pairing ALPN
  (`alan/pair/1`), presents the one-time secret and its own Ed25519 `NodeId`
  plus device label, and receives mutual confirmation.
- Both sides persist the peer's `NodeId` and metadata in their local Host
  Store. Subsequent connections use `alan/ap/1` directly.
- `alan remote revoke <peer-id>` (or Remove Device in `Alan.app`) deletes the
  peer from the allowlist, closes active QUIC connections for that `NodeId`,
  and instructs `/srv/remote-access` to expire its leases and terminate the
  affected remote Process lineage (ADR-0028 D7).

### 3. `/srv/remote-access` Bootstrap, Handoff, and Leases
- Implements the canonical `remote-access-service` contract:
  - `new/clone` allocates a bootstrap handle (`request`, `status`, `handoff`,
    `ctl`) and delivers the entry namespace root once.
  - `leases/` exposes active leases for explicit reattachment after transport
    loss; reattaching resumes `aP` streams from caller-held offsets without
    replaying turns or tool calls.
  - `/mnt/remote` exposes lineage-local peer provenance (`peer_id`, `device_label`,
    `transport_path`, `lease_expires_at`).

### 4. Host Availability & Sleep Assertion
- Remote Reachability defaults to **off**.
- When enabled in `Alan.app` or `alan host serve --remote`, macOS acquires an
  `IOPMAssertion` preventing idle system sleep while on AC power (configurable)
  and displays live reachability + connected peers.
- When the host sleeps or loses network, remote peers surface truthful offline
  state and automatically offer lease reattachment when reachability returns
  within the lease window.

## Risks / Trade-offs

- **CGNAT and corporate firewalls**: UDP hole punching frequently fails on
  symmetric CGNAT or restricted corporate Wi-Fi, falling back to HTTPS/WebSocket
  relay. Mitigation: measure relay latency explicitly in M2 acceptance and make
  self-hosted `iroh-relay` configuration first-class.
- **Dependency footprint**: Adding `iroh` expands the Cargo dependency graph.
  Mitigation: isolate Iroh behind a dedicated transport crate/feature so core
  `alan-kernel` and `alan-ap` remain untouched and `just deny` stays green.
