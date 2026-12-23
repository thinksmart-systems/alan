# Local Persistent VM Workstation and `/mnt/browser` FileServer (Phase B)

## Why

Phase A (`add-workstation-personal-root`) solves namespace starvation on a
single Mac using a Local Host-Native Workstation, but single-machine users also
want the **Digital Employee Workstation (Mode B)** experience out of the box—an
isolated, persistent, snapshot-and-rollback-capable computer where `Personal`
Root can run a dedicated browser, install Linux toolchains, and perform
long-running web/research workflows without risking the primary Mac or
contending for its keyboard and mouse. Most non-coding computer tasks happen in
a browser, where DOM/CDP plus visual inspection is far more reliable than blind
pixel clicking.

## What Changes

- Implement a **Local Persistent VM Workstation** placement backend behind the
  unified `Workstation Host` `aP` contract, reusing the virtualization
  substrate established in [ADR-0067](../../../docs/adr/0067-plan9-fileserver-containers-and-nsh-live-apps.md)
  (`apple/container` / `Virtualization.framework` on Apple Silicon macOS; KVM
  on Linux).
- Use a **dual-volume Workstation storage model**:
  - A persistent, snapshottable, rollbackable **private VM virtual disk**
    storing the Workstation's personal desk, caches, toolchains, and browser
    profile.
  - An optional **read-only host projection** of the user's host files filtered
    strictly through the host-side Two-Layer Secret Guard (`Phase A`), while
    mutations back to host repositories flow strictly through Sandboxed
    Workstream CoW clones and reviewed promotion.
- Ship the first-party **`/mnt/browser`** File-Server Service (`/srv/browser` ->
  `/mnt/browser`, `kind = "fileserver"`), usable inside both Local Persistent
  VM and Local Host-Native Workstations:
  - **Default backend**: a Workstation-owned, isolated persistent Chromium
    profile driven over CDP and projected as an `aP` tree (`tabs/`, `open`,
    `snapshot`, `act`, `downloads/`), with one-click human window takeover for
    login, MFA, or payment and zero access to primary-Mac browser cookie
    databases in `~/Library/`.
  - **Opt-in primary browser bridge**: an explicitly user-authorized bridge to
    the user's primary browser over a controlled protocol/extension with
    explicit per-tab/per-domain scope and a visible active indicator—never via
    raw `~/Library` cookie-file reads.
  - All web content read through `/mnt/browser` sets `context_tainted = true`
    (Phase A), gating sensitive external form submissions, publishing, and
    checkout actions behind explicit human Yield confirmation.

## Capabilities

### Modified Capabilities

- `container-execution-arena`: Add persistent dual-volume Local VM Workstation
  lifecycle (boot, snapshot, rollback, attach over `aP`, guarded read-only host
  projection, and reviewed promotion).

### New Capabilities

- `browser-fileserver`: Define the file-native `/mnt/browser` contract for
  Workstation-isolated persistent Chromium automation, human login/payment
  takeover, opt-in scoped primary-browser bridging, and taint-gated web
  actions.

## Impact

- Implements **Phase B** of [ADR-0073](../../../docs/adr/0073-workstation-host-personal-root-and-reverse-terminal.md).
- Entry dependency: depends on Phase A (`add-workstation-personal-root`) for
  the Two-Layer Secret Guard, `/mnt/catalog`, JIT RO Leases, and V0
  `context_tainted` egress gate.
- Affects `crates/os-host` (persistent VM Workstation backend, snapshot/reset
  lifecycle, guarded host RO projection), a new `browser-fileserver` package or
  service crate, `crates/alan` (Workstation placement selection and snapshot
  commands), and `apps/alan-gui` (Workstation switcher, snapshot/rollback UI,
  and browser takeover window).
- Prerequisite for single-Mac Mode B + Mode A fusion in Phase C
  (`add-reverse-terminal-companion`).
