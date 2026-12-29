# Design: Local Persistent VM Workstation and `/mnt/browser` FileServer (Phase B)

## Context

[ADR-0067](../../../docs/adr/0067-plan9-fileserver-containers-and-nsh-live-apps.md)
shipped ephemeral microVM execution (`ExecutionArena` over `apple/container` on
macOS Apple Silicon and Linux KVM) with `VirtioFS` and `aP` over `vsock`.
Phase A (`add-workstation-personal-root`) established the `Workstation Host`
read policy for the Root Agent, Two-Layer Secret Guard, JIT RO Leases, and V0
`context_tainted` egress gating on the local Host-native backend. Phase B
reuses that same virtualization substrate to deliver a persistent, single-Mac
Mode B Workstation and adds Alan's highest-leverage computer-use FileServer:
`/mnt/browser`.

## Goals / Non-Goals

**Goals:**
- Provide an out-of-the-box persistent Local Linux VM Workstation on a single
  Mac (and Linux KVM) behind the exact same `aP` `Workstation Host` contract.
- Support dual-volume storage: snapshottable/rollbackable private VM disk plus
  host-side Secret-Guard-filtered read-only projection of host files.
- Deliver `/mnt/browser` over `aP` with a Workstation-owned persistent Chromium
  profile as default, human takeover for login/MFA/payment, and an opt-in
  scoped primary-browser bridge.
- Enforce `context_tainted = true` on all ingested web content so browser
  actions with external side effects stay human-gated.

**Non-Goals:**
- No local Apple Silicon `VZMacOSVirtualMachine` (deferred optional placement
  beyond Phase C).
- No primary-Mac reverse terminal `/mnt/term` or general `/mnt/desktop`
  Accessibility FileServer (owned by Phase C
  `add-reverse-terminal-companion`).
- No scraping or direct reading of primary-Mac browser SQLite cookie/login
  files under `~/Library/`.
- No automated solving or bypassing of CAPTCHAs or anti-bot gates (those
  trigger human takeover).

## Decisions

### 1. Dual-Volume Persistent Local VM Workstation
- **Private Persistent Disk**: Provision a sparse local virtual disk image
  stored under Alan's managed Workstation data directory (outside any host
  project directory). It holds the Workstation's Linux rootfs overlay, personal
  workspace, tool caches, and `/mnt/browser` persistent Chromium profile.
  Expose explicit `snapshot`, `restore`, and `reset` operations via Host
  Command Plane (`alan workstation snapshot|rollback|reset`) and `Alan.app`.
- **Guarded Host Read-Only Projection**: When enabled, project the user's host
  read root into the VM strictly **read-only** through the host-side `HostDirFs`
  Two-Layer Secret Guard over `aP`/`vsock` (or read-only filtered mount). The
  guest VM never receives host credentials, `~/.ssh`, `~/Library/`, or raw
  unfiltered host mounts.
- **Promotion Back to Host Repositories**: Edits made by a Workstream targeting
  a host repository run on an isolated CoW/guest copy and apply back to the
  host repo only through Alan's existing reviewed patch/promotion path
  (`container-execution-arena/spec.md`), never via direct ambient writable
  mounts of the host home directory.
- **Unified `aP` Surface**: Both `alan` CLI and `Alan.app` attach to the VM
  Workstation over `aP` using the identical client code path used for Local
  Host-Native and remote Iroh Workstations.

### 2. `/mnt/browser` FileServer Architecture
- Follows `file-server-plugin-contract`: served at `/srv/browser`, mounted at
  `/mnt/browser`, exposing ordinary `aP` files:
  - `status` (backend mode, active tab count, takeover state), `ctl`
    (commit-on-clunk control verbs: `open`, `close`, `takeover`, `release`,
    `switch_backend`),
  - `tabs/<id>/{meta.json,url,snapshot.txt,screenshot.png,act,events}` where
    `snapshot.txt` provides structured DOM/Accessibility refs for reliable
    element targeting,
  - `downloads/` (bounded download staging directory inside the Workstation).
- **Default Isolated Chromium Backend**: Launches a dedicated Chromium instance
  with a persistent Workstation-owned profile directory inside the VM (or
  Workstation data store on Host-Native). When a page requires authentication,
  MFA, CAPTCHA, or payment, `/mnt/browser` emits a takeover Yield and surfaces
  the live browser viewport (local window or streamed view in `Alan.app`) so
  the user acts directly without ever exposing secrets to the LLM.
- **Opt-In Primary Browser Bridge**: Users may explicitly enable a scoped
  bridge to their primary browser (for example via a browser extension or
  controlled browser MCP/CDP relay) constrained to explicitly selected tabs or
  domains, displaying a persistent in-browser and `Alan.app` active indicator.
  Raw host cookie databases in `~/Library/` remain completely blocked by Layer 1
  Secret Guard.
- **Taint & Side-Effect Gating**: Reading any page snapshot, text, or download
  from `/mnt/browser` marks the calling Agent's context `context_tainted = true`
  (Phase A). High-impact browser mutations (submitting forms to external
  services, posting public content, account/credential edits, purchases, or
  any action on a bridged primary-browser tab outside explicit read-only
  inspection) require explicit human Yield confirmation.

## Risks / Trade-Offs

- **Linux VM cannot build macOS/Xcode targets**: Single-Mac macOS developers
  remain free to keep macOS native builds on the Local Host-Native Workstation
  placement while delegating browser/research/Linux tasks to the Local VM
  Workstation behind the same `Workstation Host` UI.
- **Primary browser bridge attack surface**: Bridging a signed-in primary
  browser carries higher blast radius than the isolated Workstation Chromium
  profile. Mitigation: strictly opt-in (off by default), scoped per-domain/tab,
  non-persistent across host restarts unless explicitly renewed, and subject to
  `context_tainted` Yield gates on mutations.
