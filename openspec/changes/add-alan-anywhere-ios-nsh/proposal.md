# Native `nsh` iOS Companion and Stateless APNs Wake Bridge (M3)

## Why

Once M1 (`consolidate-single-instance-host`) provides one canonical `alan9`
instance and M2 (`add-iroh-remote-ap-access`) provides zero-account Iroh `aP`
connectivity, the highest-value mobile workflow for Alan is Human-in-the-End
(HITE) triage on the go: receiving timely alerts when a Workstream hits a
blocking Yield, approving with biometric owner authority, monitoring progress,
and dispatching new tasks by voice or text. Building the iPhone companion on
`nsh` keeps the entire stack (`iroh` + `alan-ap` + UI) pure Rust end-to-end
while isolating iOS system hooks into a thin `platform_ios` bridge and using a
zero-account stateless APNs wake bridge to overcome iOS background socket
suspension.

## What Changes

- Create a standalone `apps/alan-ios` crate built on `nsh` (`nsh-ui-sdk`) that
  embeds the pure-Rust Iroh + `alan-ap` client directly and shares `aP` state
  projections with `apps/alan-gui`.
- Deliver three focused mobile HITE views:
  1. **Yield Triage Cards** (evidence, diff preview, approve/reject/structured
     response),
  2. **Active Workstreams** (live status, brief guidance, interrupt/takeover),
  3. **Quick Capture** (voice or text dispatch to the current workstation's
     Root Agent or a chosen live project Workstream).
- Isolate iOS platform capabilities into a thin `platform_ios` module: APNs
  registration and deep-linking, Keychain + FaceID/TouchID gating, camera QR
  pairing, voice/audio capture, and foreground/background lifecycle hooks.
- Recognize paired mobile devices backed by Keychain Ed25519 keys + local
  biometric confirmation as authenticated Owner Human surfaces capable of
  resolving ADR-0071 human-only Yields.
- Add a minimal, zero-account, stateless **APNs wake bridge** (e.g., Cloudflare
  Worker) that forwards content-free wake signals from a paired Mac to APNs
  without storing user accounts or inspecting plaintext task/repo data.

## Capabilities

### New Capabilities

- `alan-anywhere-ios`: Durable product and security contract for the native
  `nsh` iOS companion, `platform_ios` adapter boundaries, biometric Owner Human
  Yield authority, and the zero-account stateless APNs wake bridge.

## Impact

- Implements **M3** of [ADR-0072](../../../docs/adr/0072-single-instance-host-and-alan-anywhere.md).
- Entry dependencies: depends on M1 (`consolidate-single-instance-host`) and M2
  (`add-iroh-remote-ap-access`).
- Adds `apps/alan-ios` (standalone crate outside the root Cargo workspace,
  mirroring `apps/alan-gui`) and a minimal stateless wake-bridge worker package.
- Preserves core crate independence (`alan-kernel` and `alan-ap` remain free of
  iOS/UI dependencies).
