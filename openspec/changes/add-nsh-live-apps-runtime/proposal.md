# Proposal: Plan 9 `rio`-Style Alan Desktop OS UI, `nsh` `.nshpkg` Live Apps Runtime, and `/mnt/ui/<app>` Bridge

> **Paused.** Require an explicit decision after product readiness and daily-use qualification. Exercise the two real starter apps through direct scoped operations. Keep Fusion and guest verification separate. No generic handler registry is required. Phases 3–5 are deferred.

## Why

Chat-first sidebars and Markdown tables break down when Pro Users orchestrate concurrent workstreams, inspect OpenSpec progress, watch live metrics/budgets, and collaborate with agents on structured domain views. With `nsh 0.9+` (TSX -> QuickJS bytecode `.nshpkg`, built-in TypeScript 7 `nsh check`, headless `nsh test`, native AppKit/GTK/GPUI rendering, capability sandboxing, and host embedding) and `nsh-ui-sdk` (10 headless primitives + `nsh-agent/0.3` semantic bridge), `Alan.app` can deliver a genuine **Plan 9 `rio`-style native Agent OS desktop** where human and agent windows live side by side over the same `aP` file tree.

## What Changes

- **Plan 9 `rio`-Style Native Desktop OS UI in `Alan.app`**:
  - The system bar provides creation, cross-instance activity, pending decisions and tiling controls.
  - One scrolling desktop spans projects and instances. Acme-style window tags expose the source path and view operations. A compact Dock maps the viewport and opens the system launcher.
  - Session history is an on-demand Namespace view. Project binding scopes both discovery and recovery. Focus live work first. Explicit historical restoration may open a separate foreground instance.
  - **Fusion Mode (Host-Native Pop-Out)**: pop any desktop window out into an independent macOS/Linux native OS window managed by the host window manager.
  - Strictly preserves pure `aP`, zero private business DB, zero ambient background daemon, and no embedded PTY.
- **QuickJS `.nshpkg` Sandbox Host**: Embed `nsh`'s QuickJS package runtime inside `Alan.app` (`nsh-core 0.9+`) with **zero ambient host filesystem or network access**; each mounted app receives only a capability-scoped `aP` handle bound to its project/workstream allowlist.
- **Bi-Directional `/mnt/ui/<app>` Semantic Bridge**: Expose an authorized app's `nsh-ui-sdk` `nsh-agent/0.3` bridge (`snapshot`, `query`, `act`, `observe`, fail-closed HMAC `confirmToken`) as an `aP` `FileServer` at `/mnt/ui/<app>` so humans and agents co-operate on live native windows.
- **Agent App Authoring Loop & Two Dogfooded Starter `.nshpkg` Apps**:
  - Ship an `alan-live-app` skill enforcing `nsh check` + `nsh test` + `nsh build` before launching an app onto the desktop, plus explicit project retention, personal installation and sharing choices.
  - Dogfood two default-installed, uninstallable TSX + `nsh-ui-sdk` `.nshpkg` apps: **Workstreams & Spec Tracker** and **Live Metrics & Budget Monitor**.

## Impact

Phase 8 in [ADR-0068](../../../docs/adr/0068-personal-computing-and-composable-intelligence.md).

- Affected components: `apps/alan-gui`, `crates/os-host` (`/mnt/ui/<app>` `FileServer` registration), `crates/service-manager` (Quartermaster package lifecycle and verified artifact references), new starter apps under `apps/alan-live-apps/`, and `.agents/skills/alan-live-app/`.
- Architectural authority: [ADR-0067](../../../docs/adr/0067-plan9-fileserver-containers-and-nsh-live-apps.md) (amending [ADR-0064](../../../docs/adr/0064-file-tree-native-alan-gui-direction.md)'s UI-layer windowing boundary).
