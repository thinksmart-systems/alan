# Single-Instance `alan9` Host and Alan Anywhere

Accepted direction, 2026-12-22. Amends [ADR-0028](0028-remote-attachment-model.md),
[ADR-0056](0056-bare-alan-attaches-to-root-agent.md),
[ADR-0064](0064-file-tree-native-alan-gui-direction.md),
[ADR-0066](0066-file-native-external-control-plane.md), and
[ADR-0068](0068-personal-computing-and-composable-intelligence.md).
Delivery is tracked in OpenSpec. Existing canonical contracts remain in force
until their respective OpenSpec changes are implemented and synchronized.

## Problem

Alan's current multi-instance host model—where bare `alan`, each project in
`Alan.app`, and each external `alan mcp-serve` / `alan rpc` caller boots its own
isolated `AlanOsHost`—creates three structural product failures:

1. **Fragmented external-agent supervision**: When Codex or Antigravity invokes
   `alan_start`, `alan mcp-serve` spawns a separate headless host invisible to
   `Alan.app`. The user cannot see live work, approve human-only Yields, or
   manage [external client access](0071-revocable-agent-delegation.md)
   from one place unless they manually wire `attach_runtime_dir` per boot.
2. **Multi-boot complexity**: `Alan.app` manages multiple `alan host serve`
   child processes with colliding per-boot PIDs and duplicated service trees,
   even though Plan 9 per-Process namespaces were designed to isolate domains
   inside one kernel instance.
3. **No canonical target for Alan Anywhere**: Remote access from another Mac or
   an iPhone requires one stable, addressable Alan instance per machine rather
   than ephemeral hosts tied to individual terminal tabs or MCP stdio pipes.

## Decisions

### M1. One Canonical `alan9` Instance per User/Channel

1. **Single live instance, per-Process isolation**: Each host machine runs at
   most one canonical `alan9` instance per user/channel, bound to a well-known
   local `aP` Unix socket under the Host runtime directory (for example,
   `~/Library/Application Support/Alan/run/namespace.ap.sock`).
   - **Not a God Root**: Consolidating the kernel instance does not merge
     authority. Every Project and Workstream remains isolated by its own
     Process namespace, explicit Host Mount Grants, OS sandbox confinement
     (`governed`, `confined-smart`, `confined-trusted`), and
     `AgentActorView::Client` write bounds. There is no implicit cross-project
     mount or global shared chat history.
   - **Explicit lifecycle, not an opaque daemon**: `Alan.app` hosts or attaches
     to the canonical instance on desktop. Closing windows keeps active work
     alive; quitting (`⌘Q`) confirms and shuts down cleanly unless the user has
     explicitly enabled Remote Reachability mode (or runs an explicit
     headless host on a dedicated Mac). Explicit `--isolated` / ephemeral boots
     remain available for tests, CI, and deliberate scratch runs.
2. **Attach-first CLI and external control plane**:
   - Bare `alan`, `alan mcp-serve`, and `alan rpc` become **thin attach-first
     clients** of the canonical instance by default.
   - When an external agent (Codex, Antigravity, or a script) calls
     `alan_start` or `alan_submit`, it binds or creates a scoped Workstream /
     Agent Process inside the canonical instance instead of spawning an orphan
     headless host.
   - Work submitted through an external client appears in `Alan.app` with
     its origin, live evidence and human-only Yield prompts. Users can
     guide it directly. [ADR-0071](0071-revocable-agent-delegation.md)
     keeps client access management separate.
   - Multiple external agents (for example, Codex and Antigravity concurrently)
     bind separate Workstreams or Agent Processes under the single-delegate-per-Process
     rule without clobbering each other.
   - If no canonical instance is running, external clients fail closed with a
     clear remediation message (or trigger an explicit, user-configured launch
     of the canonical host) rather than silently spawning detached hosts.

### M2. Zero-Account Remote `aP` over Iroh (Mac-to-Mac First)

1. **File-native remote semantics preserved**: Remote access implements
   [ADR-0028](0028-remote-attachment-model.md) and
   [`remote-access-service`](../../openspec/specs/remote-access-service/spec.md)
   (`/srv/remote-access`, `new/clone` -> `handoff`, `leases/` stream-offset
   resumption, and immediate lineage termination on device revocation). No
   second HTTP/REST/WebSocket semantic API is introduced.
2. **Iroh as the default replaceable byte transport**:
   - Use pure-Rust **Iroh** (QUIC stream multiplexing, NAT hole-punching, TLS
     1.3 with Ed25519 `NodeId` end-to-end encryption, and automatic encrypted
     relay fallback) to carry raw `aP` streams across networks.
   - Because byte delivery is replaceable (ADR-0028 D11), initial bring-up may
     use public Iroh relays while production deployments may point at
     self-hosted stateless `iroh-relay` nodes that forward ciphertext only.
3. **Zero-account QR / pairing-code trust**:
   - The host (`Alan.app` or `alan remote pair`) displays a short-lived pairing
     QR code or text token containing its `NodeId`, one-time pairing secret,
     and relay hint.
   - A peer scans or enters the token once to complete mutual Ed25519
     public-key allowlisting stored in the local Host Store. No Alan Cloud
     account, central device directory, or cloud database is required.
   - Revoking a peer removes its public key from the allowlist and terminates
     its active remote lease and Process lineage immediately.
4. **Mac-to-Mac verification before mobile**:
   - Deliver `alan attach --remote <peer>` and remote host attachment in
     `Alan.app` first (for example, MacBook Air attaching to a home or office
     Mac) to validate real-world NAT traversal, Wi-Fi/cellular handoffs, and
     `leases/` reconnection without re-driving execution.
5. **Truthful host availability**:
   - Remote Reachability is an explicit opt-in toggle on the host. When enabled
     on AC power, the host acquires a system sleep-prevention assertion and
     displays paired-device status. When the host sleeps or is unreachable,
     remote clients report offline status truthfully rather than inventing
     stale state.

### M3. Native `nsh` iOS Companion and Stateless APNs Wake Bridge

1. **Pure-Rust `alan-ios` on `nsh`**:
   - Build the iPhone companion on `nsh` (`nsh-ui-sdk`), embedding `iroh` and
     the `alan-ap` client directly in Rust. This eliminates a separate
     business-logic FFI layer and lets `alan-ios` share `aP` state projections
     with `apps/alan-gui`.
   - Tailor mobile presentation to Human-in-the-End (HITE) ergonomics rather
     than desktop tiled layouts:
     - **Yield Triage**: inspect diff/evidence and approve, reject, or answer
       structured prompts.
     - **Active Workstreams**: monitor progress, send brief guidance, or
       interrupt a running turn.
     - **Quick Capture**: dispatch a task by voice or text into Personal or a
       selected project Workstream.
2. **Thin isolated `platform_ios` bridge**:
   - Isolate iOS-only system hooks into a dedicated platform module: APNs
     registration and notification deep-linking, Keychain + FaceID/TouchID
     gating, camera QR scanning, voice/audio capture, and foreground/background
     lifecycle callbacks (suspending Iroh cleanly on background and reattaching
     `leases/` on foreground).
3. **Human owner authority on mobile**:
   - A paired mobile device protected by hardware-backed Keychain Ed25519 keys
     and local biometric confirmation (FaceID/TouchID) is an authenticated
     owner-human surface permitted to resolve ADR-0071 human-only Yields
     (approvals and grant expansion), distinct from external automation
     delegates.
4. **Zero-account stateless APNs wake bridge**:
   - iOS suspends background sockets, so P2P connections cannot deliver real-time
     Yield alerts while the app is backgrounded.
   - During QR pairing, `alan-ios` transfers its APNs device token and a random
     per-pair wake secret to the Mac Host Store.
   - When a blocking Yield or [ADR-0070](0070-proactive-personal-computing.md)
     Proposal occurs, the Mac posts a minimal, content-free wake signal through
     a thin stateless bridge (for example, a Cloudflare Worker) to APNs.
   - Tapping the notification wakes `alan-ios`, which reconnects via Iroh and
     fetches full evidence over `aP`. The bridge stores no accounts, no session
     state, and sees no plaintext task or repository data.

### M4. Plan 9-Style Bidirectional Peer Mounting (`/mnt/peer/<alias>` & `/mnt/term/<name>`)

1. **Directional peer import (`/mnt/peer/<alias>`, ADR-0028 D12)**:
   - A local canonical `alan9` host (or a targeted local Process via
     `--target-pid`) MAY mount a paired peer's exported `aP` namespace tree
     under `/mnt/peer/<alias>` over Iroh (`alan/ap/1`) via `HostCommandPlane`
     (`mount_peer`, `unmount_peer`, `list_peer_mounts`) and CLI
     (`alan remote mount`, `alan remote unmount`, `alan remote mounts`).
   - Operations on `/mnt/peer/<alias>` execute on the exporting peer under its
     Remote Entry Process lineage.
   - **Strict directionality**: importing Peer B into Peer A opens only an
     outbound `aP` attachment and NEVER exposes Peer A's local namespace back
     to Peer B.
2. **Explicit, revocable reverse export (`/mnt/term/<name>`)**:
   - Following Plan 9's `/mnt/term`, an authenticated remote client on
     `alan/ap/1` MAY open an explicit reverse-export stream
     (`export <lease_id> <name> <read-only|read-write>\n`) backed by a bounded
     local `FileServer` (such as a local directory via `HostDirFs` wired from
     `alan attach --remote <peer> --export <name>=<local-dir>[:ro|:rw]`).
   - The destination host mounts the reverse-exported tree strictly inside that
     remote lease's private `LiveNamespace` at `/mnt/term/<name>`, enforces
     fail-closed read-only access when `:ro` is requested, and keeps it
     invisible to `/agent/root`, the Login Namespace Template, and unrelated
     local Processes.
   - Closing the export stream, detaching or expiring the lease, or revoking
     the peer immediately unmounts `/mnt/term/<name>` (and revocation/expiry
     terminates the remote lineage as in M2).

## Delivery Map

Each milestone requires its own OpenSpec change and verification evidence before
advancing. This roadmap aligns with
[ADR-0068](0068-personal-computing-and-composable-intelligence.md#product-readiness-order)
and does not reactivate deferred Phases 3–5 or paused Phase 8.

| Milestone | OpenSpec owner | Observable Exit Condition |
| --- | --- | --- |
| **M1** | [`consolidate-single-instance-host`](../../openspec/changes/consolidate-single-instance-host/proposal.md) | Codex, Antigravity, terminal `alan`, and `Alan.app` share one canonical live instance; per-project namespace/grant/sandbox isolation holds; external runs appear in `Alan.app` with guidance and separate ADR-0071 access management; `--isolated` keeps test/CI isolation. |
| **M2** | [`add-iroh-remote-ap-access`](../../openspec/changes/add-iroh-remote-ap-access/proposal.md) | A MacBook attaches to a remote Mac across NAT/relay via `alan attach --remote` and `Alan.app`, survives network switch via `leases/` without replay, and immediately terminates remote lineage on revocation. |
| **M3** | [`add-alan-anywhere-ios-nsh`](../../openspec/changes/add-alan-anywhere-ios-nsh/proposal.md) | An iPhone paired by QR receives an APNs wake alert for a blocking Yield, opens into the evidence card over Iroh `aP`, approves with FaceID, monitors Workstreams, and dispatches a voice/text task. |
| **M4** | [`add-bidirectional-peer-mounts`](../../openspec/changes/add-bidirectional-peer-mounts/proposal.md) | Peer A directionally mounts Peer B at `/mnt/peer/<alias>` without exposing Peer A back to Peer B; `alan attach --remote <peer> --export <name>=<dir>[:ro|:rw]` exposes `/mnt/term/<name>` strictly inside the remote lease lineage with fail-closed `:ro` enforcement and immediate unmount on stream close, lease detach/expiry, or peer revocation. |

## Explicit Non-Goals

- **No God Root or shared global conversation**: consolidating the live `alan9`
  instance never grants cross-project mounts or mixes unrelated task contexts.
- **No Alan Cloud account or state-sync backend**: pairing, relay forwarding,
  and APNs wake bridging remain zero-account and zero-plaintext.
- **No second remote semantic API**: remote clients interact strictly through
  `aP` over `/srv/remote-access` and the handed-off namespace.
- **No IM-first semantic coupling**: any future chat/IM integration remains an
  optional external `aP` client, never a primary authority surface.

## Consequences and Trade-Offs

- **Positive**: eliminates external-agent split-brain, simplifies `Alan.app`
  host supervision, unlocks seamless Codex/Antigravity/human co-supervision,
  and gives Alan Anywhere a clean, single-stack pure-Rust foundation from
  kernel to iPhone.
- **Cellular CGNAT and corporate firewalls**: many mobile connections will route
  through encrypted `iroh-relay` servers rather than direct UDP holes; latency
  and reconnect behavior must be measured on real cellular networks during M2
  and M3.
- **Host power/sleep**: home or office Macs must remain awake while Remote
  Reachability is enabled; offline handling must stay explicit and non-magical.
- **Test isolation**: existing multi-instance integration tests must explicitly
  opt into `--isolated` / private runtime directories so they do not contend
  for the user's canonical socket.

## References

- [ADR-0028: Remote Attachment Model](0028-remote-attachment-model.md)
- [ADR-0044: One System-Level Alan OS Instance per Channel (historical)](0044-one-system-level-alan-os-instance-per-channel.md)
- [ADR-0045: Local Hosts Attach Over aP Unix Sockets](0045-local-hosts-attach-over-ap-unix-sockets.md)
- [ADR-0056: Bare `alan` Owns a Foreground Instance](0056-bare-alan-attaches-to-root-agent.md)
- [ADR-0064: File-Tree-Native Alan GUI Direction](0064-file-tree-native-alan-gui-direction.md)
- [ADR-0066: File-Native External Control Plane](0066-file-native-external-control-plane.md)
- [ADR-0068: Personal Computing and Composable Intelligence](0068-personal-computing-and-composable-intelligence.md)
- [ADR-0070: Proactive Personal Computing](0070-proactive-personal-computing.md)
- [ADR-0071: Revocable Agent Delegation and Human Control](0071-revocable-agent-delegation.md)
- [OpenSpec `remote-access-service`](../../openspec/specs/remote-access-service/spec.md)
- [OpenSpec `external-control-plane`](../../openspec/specs/external-control-plane/spec.md)
