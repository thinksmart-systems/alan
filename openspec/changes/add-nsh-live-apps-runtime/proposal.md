# Proposal: `nsh` `.nshpkg` Live Apps Runtime, Dual Presentation Modes, and `/mnt/ui/<app>` Bridge

## Why

Chat transcripts and Markdown tables break down when Pro Users supervise concurrent workstreams, inspect OpenSpec progress, track live metrics/budgets, or review structured domain data. With `nsh 0.9+` (TSX -> QuickJS bytecode `.nshpkg`, built-in TypeScript 7 `nsh check`, headless `nsh test`, native AppKit/GTK/GPUI rendering, and host embedding) and `nsh-ui-sdk` (10 headless primitives + `nsh-agent/0.3` semantic bridge), Alan can let agents author, verify, and launch capability-scoped native apps that collaborate bi-directionally with both humans and agents over `aP`.

## What Changes

- **QuickJS `.nshpkg` Sandbox Host in `Alan.app`**: Embed `nsh`'s QuickJS package runtime inside `Alan.app` (`nsh-core 0.9+`) with **zero ambient host filesystem or network access**; each mounted app receives only a capability-scoped `aP` handle bound to its project/workstream allowlist.
- **Dual Presentation Modes (Fusion + Project Tiling Canvas)**:
  - **Fusion Mode**: Dock a live app inside the active Canvas or pop it out into an independent native OS window.
  - **Independent Canvas Mode**: Tile multiple live views side by side inside a focused project (e.g., Root conversation, Workstreams/Spec tracker, Live Metrics, custom agent-grown panel), while strictly preserving pure `aP`, zero private DB, zero ambient daemon, and no embedded PTY.
- **Bi-Directional `/mnt/ui/<app>` Semantic Bridge**: Expose every loaded app's `nsh-ui-sdk` `nsh-agent/0.3` bridge (`snapshot`, `query`, `act`, `observe`, fail-closed HMAC `confirmToken`) as an `aP` `FileServer` at `/mnt/ui/<app>` so humans and agents co-operate on live native UI.
- **Agent App Authoring Loop & Two Dogfooded Starter `.nshpkg` Apps**:
  - Ship an `alan-live-app` skill enforcing `nsh check` + `nsh test` + `nsh build` before presenting an app, plus `Ephemeral -> Promote` lifecycle.
  - Dogfood two default-installed, uninstallable TSX + `nsh-ui-sdk` `.nshpkg` apps: **Workstreams & Spec Tracker** and **Live Metrics & Budget Monitor**.

## Impact

- Affected components: `apps/alan-gui` (after Phase 0 upgrade to `nsh-core 0.9`), `crates/os-host` (`/mnt/ui/<app>` `FileServer` registration), `crates/service-manager` (Quartermaster `kind = "app"` `.nshpkg` catalog), new starter apps under `apps/alan-live-apps/`, and `.agents/skills/alan-live-app/`.
- Architectural authority: [ADR-0067](../../../docs/adr/0067-plan9-fileserver-containers-and-nsh-live-apps.md).
