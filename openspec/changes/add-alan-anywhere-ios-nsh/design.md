# Design: Native `nsh` iOS Companion and Stateless APNs Wake Bridge (M3)

## Context

With M1 (single canonical `alan9` instance) and M2 (zero-account Iroh `aP`
transport), any device can attach to a user's Mac over `aP`. On iOS, however,
two mobile-specific constraints apply:
1. iOS aggressively suspends background processes and UDP/QUIC sockets, so
   real-time Yield notifications cannot rely on an always-open P2P socket.
2. Phone ergonomics center on fast HITE triage (approving a Yield, glancing at
   Workstream progress, dictating a new task) rather than desktop multi-tile
   layouts.

[ADR-0072](../../../docs/adr/0072-single-instance-host-and-alan-anywhere.md)
addresses both by building `apps/alan-ios` natively on `nsh` (pure Rust
end-to-end) and adding a zero-account, content-free APNs wake bridge.

## Goals / Non-Goals

**Goals:**
- Pure-Rust `apps/alan-ios` on `nsh` embedding `iroh` + `alan-ap` directly,
  reusing `aP` state projections from `apps/alan-gui`.
- Sub-second foreground wake from an APNs notification into the exact Yield
  evidence card via `leases/` reattachment.
- Biometric-confirmed (FaceID/TouchID) Owner Human authority for ADR-0071
  human-only Yields (approvals and Host Mount grants).
- Zero-account, zero-plaintext APNs wake bridge (no user accounts, no cloud DB).

**Non-Goals:**
- No full terminal emulator or multi-tile desktop workspace on iPhone.
- No cloud conversation history, cloud account login, or plaintext push payloads.
- No background VoIP/audio hacks to keep P2P sockets alive in iOS background.

## Decisions

### 1. Standalone `apps/alan-ios` on `nsh` + Shared `aP` Projections
- `apps/alan-ios` lives outside the root Cargo workspace (like `apps/alan-gui`),
  linking only `alan-ap`, `alan-agent-protocol`, the M2 Iroh `aP` client, and
  `nsh` / `nsh-ui-sdk`.
- Shared read-only `aP` projection types (Workstream summary, Yield card model,
  activity/evidence parser) are factored into a small UI-free shared crate or
  module only once both `apps/alan-gui` and `apps/alan-ios` consume them
  (satisfying the two-production-callers rule).
- Three core mobile screens:
  1. **Inbox / Yields**: pending human-only approvals and structured questions
     with bounded diff/evidence previews and explicit Approve / Reject actions.
  2. **Workstreams**: live named work on the selected workstation, with
     guidance, interrupt and takeover. Keep ad hoc executions under Agents
     when there is no evidence linking them to named work. Surface pending
     decisions from any of these sources in Needs You.
  3. **Quick Capture**: the bottom composer addresses the workstation's
     Root Agent by default. An explicit selection addresses a live target.

Personal describes the environment without a selected project. Root can
answer directly, delegate an ad hoc check, or coordinate named work. A
Workstream can outlive the process executing it. The desktop and TUI can
use a local project ledger where mounted. Remote leases omit `/mnt/work`.
On iOS, read the current Root PID and display the live AgentFS identity
(`stream_name`, then `role`) as on desktop. A label never selects a process
or proves that a checkpoint can be resumed.

### 2. Thin Isolated `platform_ios` Module
All Apple/UIKit/iOS FFI lives behind one narrow `platform_ios` module:
- **APNs**: device token registration and notification tap deep-link payload
  (`peer_id`, `request_id` opaque handle).
- **Keychain + LocalAuthentication**: hardware-backed Ed25519 device private key
  storage and FaceID/TouchID prompt before signing/committing human-only Yield
  responses.
- **Camera QR Scanner**: scans M2 `alan-pair-v1:...` QR codes from `Alan.app`.
- **Voice Capture**: iOS speech dictation / audio capture feeding the Quick
  Capture composer.
- **App Lifecycle**: `willResignActive` cleanly pauses Iroh heartbeats;
  `didBecomeActive` triggers immediate Iroh reconnect + `/srv/remote-access`
  `leases/` reattachment.

### 3. Zero-Account Stateless APNs Wake Bridge
- During M2 QR pairing, `alan-ios` sends its APNs device token and a freshly
  generated per-pair `wake_secret` over the encrypted pairing channel to the Mac
  Host Store (never logged or synced to any cloud DB).
- When a blocking Yield or ADR-0070 Proposal is emitted on the Mac, the host
  sends an HTTPS POST to the stateless wake bridge (e.g., a Cloudflare Worker)
  containing only the APNs token, authenticated `wake_secret` / app token, and
  a content-free wake hint (opaque `peer_id` + opaque `request_id`, generic
  title `"Action needed in Alan"`).
- The bridge validates rate limits, signs the APNs JWT with the app's Apple
  Push key, forwards the push to Apple APNs, and discards the request in memory.
- Tapping the notification opens `alan-ios` directly to the Yield card, which
  fetches the real prompt, diff, and evidence end-to-end encrypted over Iroh
  `aP` from the Mac.

### 4. Owner Human Authority Verification
- Unlike external MCP/RPC delegates (which are rejected fail-closed on
  human-only Yields per ADR-0071), a paired mobile device holds an explicit
  `owner_mobile` role in the host's peer allowlist.
- Committing a human-only Yield response from `alan-ios` requires local
  biometric confirmation (FaceID/TouchID) to unlock the Keychain signing
  challenge before writing `requests/<id>/response` over `aP`.

### 5. Session and Workstream continuity
Home sends to the verified Root by default. Named live Workstreams require
explicit selection. The picker shows the Process number to distinguish
duplicate names. A change of Root on the same boot retires the old route and
requires a new choice for affected drafts. A new Host boot or unpairing
clears session state. A final client-side identity read narrows the race with
other devices. It cannot make the subsequent write atomic with that read.

History is fetched on demand. The mobile namespace exposes the scoped
`/agent/history/catalog` and live Process tapes. Archived project ledgers
remain outside this workflow. The handset keeps recent messages in a separate
read-only view, bounded to the last 64 KiB and 12 conversation messages.
Tool events, system records and local submission status stay separate.

A history switch affects all devices attached to the workstation. The handset
sends one explicit `resume` command after checking the boot, PID, catalog,
local drafts and outstanding work. A queued switch can outlive the request.
Recovery creates a new recorder. Verification requires a new live recorder,
unchanged scope and a workstation-provided link to the selected source.
Older hosts can show a changed session without providing that link.

## Risks / Trade-offs

- **iOS `nsh` platform maturity**: Any gaps in `nsh` iOS text input, safe-area
  insets, or keyboard avoidance must be surfaced early and fixed in `nsh`
  rather than worked around with brittle layout hacks.
- **Cellular reconnect latency**: Waking from an APNs notification on 4G/5G
  requires fast Iroh relay handshake + lease reattach; target < 2s p95 from
  notification tap to rendered Yield card on real hardware.
- **Push bridge availability**: If the stateless APNs bridge is unreachable,
  push alerts degrade gracefully while foreground Iroh `aP` access continues to
  work independently.
