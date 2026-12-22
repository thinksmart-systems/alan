## ADDED Requirements

### Requirement: Iroh QUIC transport carries raw aP with zero-account mutual Ed25519 pairing
The `Remote Access Service` SHALL support an opt-in pure-Rust Iroh QUIC
transport carrying raw `aP` frames with TLS 1.3 + Ed25519 `NodeId` encryption,
NAT traversal, and configurable encrypted relay fallback. Peer authorization
SHALL use short-lived single-use QR or text tokens to persist a local mutual
Ed25519 allowlist in the Host Store with no cloud account, rejecting unpaired
peers before `/srv/remote-access`.

#### Scenario: Two Macs pair by token and attach remotely over aP
- **WHEN** a host Mac enables Remote Reachability and generates a short-lived pairing token, and a client Mac completes pairing and runs `alan attach --remote <peer>`
- **THEN** both Hosts record mutual Ed25519 `NodeId` allowlist entries locally without any cloud account
- **AND** the client Mac completes `/srv/remote-access` handoff over Iroh QUIC and interacts with the host's canonical `alan9` instance strictly through `aP`

#### Scenario: Unpaired peer or expired pairing token is rejected fail-closed
- **WHEN** an unknown `NodeId` connects to `alan/ap/1` or presents an expired or already-used pairing secret on `alan/pair/1`
- **THEN** the host rejects the connection before exposing `/srv/remote-access` and records no allowlist entry

#### Scenario: Network switch recovers via lease without re-driving execution
- **WHEN** a remotely attached MacBook switches networks (Wi-Fi to cellular hotspot) while a Workstream is running on the host Mac
- **THEN** the client re-establishes Iroh transport (direct or encrypted relay), reattaches its active entry under `leases/`, and resumes `aP` streams from saved offsets without replaying any turn or command

### Requirement: Remote Reachability is explicit opt-in with truthful availability and immediate revocation
Remote Reachability on a host SHALL default to disabled and require explicit
user activation (`Alan.app` setting or `alan host serve --remote`). While
enabled on AC power, the host SHALL prevent idle sleep and display paired-peer
status. Revoking a paired peer SHALL immediately remove its Ed25519 key from
the allowlist, drop its active transport connection, and terminate its remote
Process lineage.

#### Scenario: Revoking a paired Mac terminates its remote session immediately
- **WHEN** the host user revokes an actively attached peer via `alan remote revoke <peer>` or `Alan.app`
- **THEN** the host removes the peer's `NodeId`, closes its Iroh connection, and terminates the remote entry Process and descendants
- **AND** subsequent reconnection attempts from that peer fail closed
