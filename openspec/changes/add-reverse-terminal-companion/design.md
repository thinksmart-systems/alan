# Design: Reverse Terminal Companion (`/mnt/term`), Remote Workstation Fusion, and `/mnt/desktop` FileServer (Phase C)

## Context

`remote-access-service/spec.md` explicitly notes that importing a remote tree
does not implicitly expose the local namespace back to the remote lineage. That
default-closed invariant is essential for Mode B (unattended Workstation
execution). Mode A (foreground companion on the primary Mac) must therefore be
an **explicit, opt-in, human-present reverse `aP` export** modeled directly on
Plan 9's `cpu(1)` `/mnt/term`: the primary Mac's `Alan.app` opens a secondary
reverse `aP` stream to the Workstation Host and exports only a narrow,
short-lived companion tree that vanishes the instant human presence ends.

## Goals / Non-Goals

**Goals:**
- Unify Mode B (remote dedicated Mac Mini or local VM Workstation) and Mode A
  (primary-Mac foreground companion) around a single `Personal` Root and memory
  continuity.
- Enforce two-tier `/mnt/term` activation (Tier 1 read-only selection/screen;
  Tier 2 per-app allowlisted UI with TCC and visual overlay) and hard
  immediate revocation on toggle-off, screen lock, idle timeout (default 15
  min), or global Takeover shortcut.
- Provide a clean `/mnt/desktop` FileServer combining `nsh-agent/0.3` semantic
  bridges with OS Accessibility + visual actions under strict per-app
  allowlists and taint/credential Yield gates.

**Non-Goals:**
- No local Apple Silicon `VZMacOSVirtualMachine` in Phase C (retained as an
  optional future placement backend behind the same `Workstation Host`
  contract).
- No reverse exposure of primary-Mac raw shell, `$HOME` ambient reads, or
  primary-Mac Keychain/credentials over `/mnt/term`.
- No invisible background GUI automation on the primary Mac without an active
  on-screen presence overlay.

## Decisions

### 1. Plan 9 Reverse Terminal Mount (`/mnt/term`) over `aP`
- Over an already authenticated local socket (to Phase B Local VM Workstation)
  or ADR-0072 Iroh QUIC connection (to a dedicated Mac Workstation), the
  primary-Mac `Alan.app` may open a dedicated reverse-mount stream (`alan/term/1`
  or reverse `aP` channel bound to the active attachment lease).
- The Workstation Host mounts that client-exported tree exclusively at
  `/mnt/term` inside `Personal` Root's namespace (never automatically inherited
  by Sandboxed Workstreams unless explicitly passed by an approved policy).
- **Tier 1 (Read-Only Companion, one-click toggle)**:
  - `/mnt/term/status` (tier, active lease expiry, overlay state),
  - `/mnt/term/selection` (current clipboard text and explicitly shared active
    Finder/editor selection),
  - `/mnt/term/screen` (on-demand active window metadata and user-permitted
    screenshot capture).
- **Tier 2 (Interactive Companion, per-app allowlist + TCC)**:
  - `/mnt/term/ui/<app>/{meta.json,snapshot,act,ctl}` exposing only apps the
    user explicitly checked in the primary-Mac companion allowlist, gated by
    macOS Screen Recording and Accessibility permissions.
  - While Tier 2 is active, `Alan.app` renders an unmistakable translucent
    on-screen frame and live cursor/action indicator whenever the Agent
    observes or acts on the primary Mac.
- **Hard Automatic Revocation**:
  - Client-side enforcement revokes the reverse `aP` server and closes the
    reverse stream immediately on: (a) user toggle-off, (b) macOS screen lock /
    sleep notification, (c) idle timer expiry (default 15 minutes,
    configurable), or (d) global Takeover hotkey.
  - Server-side enforcement unmounts `/mnt/term` and invalidates open fids
    immediately on stream close or lease revocation.

### 2. `/mnt/desktop` FileServer (`desktop-fileserver`)
- Served at `/srv/desktop` and mounted at `/mnt/desktop` (inside a dedicated
  macOS Workstation Host) and reused locally by `Alan.app` to power
  `/mnt/term/ui/<app>`:
  - `status`, `ctl`, `windows/` (list of visible allowlisted windows),
  - `screen` (on-demand screenshot capture),
  - `apps/<id>/{meta.json,snapshot,act,ctl}`:
    - Automatically routes `nsh-ui-sdk` applications through their native
      `nsh-agent/0.3` semantic bridge (`/mnt/ui/<app>`) for deterministic
      element queries and `confirmToken` safety.
    - Uses isolated macOS Accessibility (`AXUIElement`) + CGEvent actuation for
      general allowlisted desktop apps.
- **Safety Invariants**:
  - Actions targeting macOS System Settings, Keychain Access, password
    managers, Terminal/shell apps, or account/security dialogs are denied or
    forced to explicit human Yield even if another app is allowlisted.
  - When `Personal` Root has `context_tainted == true` (Phase A), every
    mutating action on `/mnt/term/ui/<app>` (and high-impact `/mnt/desktop`
    actions) requires explicit human Yield approval.
  - Pressing the Takeover hotkey interrupts active GUI actuation immediately
    without waiting for a model turn to finish.

### 3. Dedicated Remote Workstation Fusion (ADR-0072 Iroh Alignment)
- Reuses ADR-0072 M2 (`add-iroh-remote-ap-access`) pairing, Ed25519 allowlist,
  Remote Reachability, and `leases/` without introducing any second transport
  or semantic API.
- On a dedicated Mac Mini Workstation, the operator runs a canonical
  `Workstation Host` with Personal Root, Sandboxed Workstreams, `/mnt/browser`,
  and `/mnt/desktop`; the operator's MacBook and iPhone attach remotely, and
  only the MacBook may project `/mnt/term` when interactively present.

## Risks / Trade-Offs

- **macOS TCC and overlay glitches**: Overlay windows can occasionally trap
  clicks or interfere with Touch ID / Apple Pay sheets if misconfigured.
  Mitigation: configure the overlay window as click-through (`ignoresMouseEvents = true`),
  exclude secure input contexts (suspend overlay automatically on secure input
  or system modal detection), and guarantee cleanup on process exit.
- **Latency of `/mnt/term/screen` over remote Iroh relays**: Sending full-res
  Retina screenshots over cellular/relay links adds latency. Mitigation:
  downscale and compress on-demand screenshots at the primary-Mac exporter and
  prefer structured `nsh-agent/0.3` or Accessibility text snapshots over raw
  bitmaps whenever available.
