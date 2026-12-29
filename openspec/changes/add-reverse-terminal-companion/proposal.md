# Reverse Terminal Companion (`/mnt/term`), Remote Workstation Fusion, and `/mnt/desktop` FileServer (Phase C)

## Why

Phase A (`add-workstation-personal-root`) and Phase B
(`add-local-vm-workstation-and-browser`) deliver a Root Agent with guarded workstation access,
Sandboxed Workstreams, and a single-Mac Mode B Workstation. Two gaps remain to
complete the full organic fusion of **Mode B (Digital Employee Workstation)**
and **Mode A (Primary-Mac Foreground Companion)**:

1. Users running a dedicated 24/7 Workstation (such as a Mac Mini attached over
   [ADR-0072](../../../docs/adr/0072-single-instance-host-and-alan-anywhere.md)
   Iroh `aP`) or a Local VM Workstation need a seamless, human-present way to
   share what is currently on their primary Mac screen—or let the same
   Root Agent assist inside an explicitly chosen local app—without
   creating a second Agent context or exposing their primary Mac while away.
2. General non-browser desktop applications need a unified, visible,
   per-app-governed **`/mnt/desktop`** FileServer that prefers `nsh-agent/0.3`
   semantic bridges where available and falls back to OS Accessibility and
   visual inspection elsewhere.

## What Changes

- Implement Plan 9-style (`cpu(1)`) **Reverse Terminal Projection (`/mnt/term`)**
  over `aP` (supporting both local sockets to a Local VM Workstation and
  ADR-0072 Iroh streams to a dedicated remote Mac Workstation):
  - **Unmounted by default** when the user is away or operating in pure Mode B.
  - **Two-tier human-present activation**:
    - **Tier 1 (Read-Only Companion, one-click toggle)**: projects
      `/mnt/term/selection` (clipboard and active selection) and
      `/mnt/term/screen` (on-demand screenshots and active window metadata).
    - **Tier 2 (Interactive Companion, per-app allowlist + macOS TCC)**:
      projects `/mnt/term/ui/<app>` with a persistent visible on-screen
      border/cursor overlay whenever active.
  - **Hard revocation invariants**: never exports raw primary-Mac shell or
    credentials; revokes all `/mnt/term` descriptors immediately upon
    toggle-off, macOS screen lock, configurable idle timeout (default 15
    minutes), or global Takeover shortcut.
- Deliver the **`/mnt/desktop`** File-Server Service (`/srv/desktop` ->
  `/mnt/desktop`, `kind = "fileserver"`), usable both on a dedicated
  Workstation Host (such as a Mac Mini) and as the backing UI driver for
  `/mnt/term/ui/<app>`:
  - Prefers `nsh-agent/0.3` semantic bridges (`/mnt/ui/<app>`) for native `nsh`
    apps and uses OS Accessibility + visual actions for general desktop apps.
  - Enforces per-app allowlists, renders a live visible presence overlay while
    acting, routes credential/system-settings/tainted mutations through human
    Yield, and halts immediately on Takeover.
- Verify full **Mode B + Mode A fusion** across both a remote dedicated Mac
  Workstation (over ADR-0072 Iroh) and a Local VM Workstation (Phase B).
- Keep local Apple Silicon **`VZMacOSVirtualMachine`** explicitly documented as
  an optional post-Phase-C placement backend behind `Workstation Host` rather
  than a Phase C exit gate.

## Capabilities

### Modified Capabilities

- `remote-access-service`: Add Plan 9 reverse terminal projection (`/mnt/term`)
  for attached `aP` clients with two-tier activation, visual presence, and
  immediate revocation on lock, idle timeout, disable, or Takeover.

### New Capabilities

- `desktop-fileserver`: Define the `/mnt/desktop` FileServer contract for
  per-app allowlisted GUI observation and Accessibility actuation with visible
  presence overlay, `nsh-agent/0.3` preference, and taint/credential Yield
  gates.

## Impact

- Implements **Phase C** of [ADR-0073](../../../docs/adr/0073-workstation-host-root-agent-and-reverse-terminal.md).
- Entry dependencies:
  - Phase A (`add-workstation-personal-root`) for the Root Agent, Secret Guard,
    and `context_tainted` gating;
  - Phase B (`add-local-vm-workstation-and-browser`) for single-Mac Mode B
    Workstation placement;
  - ADR-0072 M2 (`add-iroh-remote-ap-access`) for Mac-to-Mac remote Iroh `aP`
    transport.
- Affects `crates/ap` / `crates/os-host` (bidirectional/reverse `aP` mount
  stream, lease revocation hooks), a new `desktop-fileserver` service crate
  (macOS Accessibility/ScreenCaptureKit adapter isolated in platform module),
  and `apps/alan-gui` (two-tier companion toggle, per-app allowlist, screen
  overlay, lock/idle/Takeover revocation).
