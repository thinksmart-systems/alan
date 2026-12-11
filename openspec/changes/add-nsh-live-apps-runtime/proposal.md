# Proposal: Plan 9 `rio`-Style Alan Desktop OS UI, `nsh` `.nshpkg` Live Apps Runtime, and `/mnt/ui/<app>` Bridge

## Why

Chat-first sidebars and Markdown tables break down when Pro Users orchestrate concurrent workstreams, inspect OpenSpec progress, watch live metrics/budgets, and collaborate with agents on structured domain views. With `nsh 0.9+` (TSX -> QuickJS bytecode `.nshpkg`, built-in TypeScript 7 `nsh check`, headless `nsh test`, native AppKit/GTK/GPUI rendering, capability sandboxing, and host embedding) and `nsh-ui-sdk` (10 headless primitives + `nsh-agent/0.3` semantic bridge), `Alan.app` can deliver a genuine **Plan 9 `rio`-style native Agent OS desktop** where human and agent windows live side by side over the same `aP` file tree.

## What Changes

- **Plan 9 `rio`-Style Native Desktop OS UI in `Alan.app`**:
  - **Minimal OS Top Bar**: project/space switcher, `alan9` namespace status, active agent count, `Needs You` approval badge, live token/budget readout, `⌘K` launcher, and Desktop/Fusion mode controls.
  - **Multi-Window Desktop Canvas**: per-project desktop surface hosting multiple concurrent native windows—Root & child Workstream sessions (`Chat | Tape | CoW Diff`), mounted `.nshpkg` apps, and on-demand Namespace/Files inspectors—supporting drag, resize, z-order focus, double-click maximize, right-click/shortcut launch, and one-click auto-tiling.
  - **Fusion Mode (Host-Native Pop-Out)**: pop any desktop window out into an independent macOS/Linux native OS window managed by the host window manager.
  - Strictly preserves pure `aP`, zero private business DB, zero ambient background daemon, and no embedded PTY.
- **QuickJS `.nshpkg` Sandbox Host**: Embed `nsh`'s QuickJS package runtime inside `Alan.app` (`nsh-core 0.9+`) with **zero ambient host filesystem or network access**; each mounted app receives only a capability-scoped `aP` handle bound to its project/workstream allowlist.
- **Bi-Directional `/mnt/ui/<app>` Semantic Bridge**: Expose every loaded app's `nsh-ui-sdk` `nsh-agent/0.3` bridge (`snapshot`, `query`, `act`, `observe`, fail-closed HMAC `confirmToken`) as an `aP` `FileServer` at `/mnt/ui/<app>` so humans and agents co-operate on live native windows.
- **Agent App Authoring Loop & Two Dogfooded Starter `.nshpkg` Apps**:
  - Ship an `alan-live-app` skill enforcing `nsh check` + `nsh test` + `nsh build` before launching an app onto the desktop, plus `Ephemeral -> Promote` lifecycle.
  - Dogfood two default-installed, uninstallable TSX + `nsh-ui-sdk` `.nshpkg` apps: **Workstreams & Spec Tracker** and **Live Metrics & Budget Monitor**.

## Impact

- Affected components: `apps/alan-gui`, `crates/os-host` (`/mnt/ui/<app>` `FileServer` registration), `crates/service-manager` (Quartermaster `kind = "app"` `.nshpkg` catalog), new starter apps under `apps/alan-live-apps/`, and `.agents/skills/alan-live-app/`.
- Architectural authority: [ADR-0067](../../../docs/adr/0067-plan9-fileserver-containers-and-nsh-live-apps.md) (amending [ADR-0064](../../../docs/adr/0064-file-tree-native-alan-gui-direction.md)'s UI-layer windowing boundary).
