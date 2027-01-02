# Proposal: Plan 9 `rio`-Style Alan Desktop OS UI, `nsh` `.nshpkg` Live Apps Runtime, and `/mnt/ui/<app>` Bridge

> **Paused.** Require an explicit decision after product readiness and daily-use qualification. Exercise the two real starter apps through direct scoped operations. Keep Fusion and guest verification separate. No generic handler registry is required. Phases 3–5 are deferred.

[Phase 6.5](../archive/2027-01-02-edit-live-evaluations/design.md) tested upstream native TSX separately. [Phase 7 P1](../program-live-surfaces/design.md) productizes local-only, confined single-user TSX replacement inside `Alan.app` without resuming this change, enabling `.nshpkg` extension distribution, or authorizing Quartermaster `[views]` packages.

## Why

The historical guest and bytecode choices below require a new decision
if this work resumes. Alan uses the upstream native TypeScript interpreter
for Code Mode and commands. The paused design does not authorize restoring
a JavaScript VM or exposing desktop authority to that interpreter.

Chat-first sidebars and Markdown tables break down when Pro Users orchestrate concurrent workstreams, inspect OpenSpec progress, watch live metrics/budgets, and collaborate with agents on structured domain views. With `nsh 0.10.0` (`nsh publish --extension` -> QuickJS bytecode `.nshpkg`, `nsh-package` cryptographic verification and crash-rollback lifecycle, `nshm` build-time shared module base via `HostProfile`, built-in TypeScript 7 `nsh check`, headless `nsh test`, native AppKit/GTK/GPUI rendering, capability sandboxing, and host embedding), `nsh-ui-sdk` (headless primitives + `nsh-agent/0.3` semantic bridge), and [ADR-0074](../../../docs/adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md)'s composable Quartermaster package model, `Alan.app` can deliver a genuine **Plan 9 `rio`-style native Agent OS desktop** where human and agent windows live side by side over the same `aP` file tree.

## What Changes

- **Plan 9 `rio`-Style Native Desktop OS UI in `Alan.app`**:
  - The system bar provides creation, cross-instance activity, pending decisions and tiling controls.
  - One scrolling desktop spans projects and instances. Acme-style window tags expose the source path and view operations. A compact Dock maps the viewport and opens the system launcher.
  - Session history is an on-demand Namespace view. Project binding scopes both discovery and recovery. Focus live work first. Explicit historical restoration may open a separate foreground instance.
  - **Fusion Mode (Host-Native Pop-Out)**: pop any desktop window out into an independent macOS/Linux native OS window managed by the host window manager.
  - Strictly preserves pure `aP`, zero private business DB, zero ambient background daemon, and no embedded PTY.
- **Strict `nshm` vs `nsh publish --extension` (`.nshpkg`) Boundary**:
  - `nshm` (`nsh add` / `nsh.lock`, e.g., `nsh-ui-sdk` and shared Alan UI/`aP` modules) is strictly a **build-time shared module base** declared in `Alan.app`'s `HostProfile` (`requires`), never a runtime plugin installation mechanism.
  - Runtime-installable Tile views use `nsh 0.10.0`'s **`nsh publish --extension`** (`--host`, `--api`, `activate(api)`) and **`nsh-package`** (`TrustStore` two-level Ed25519 offline root -> certified release key, monotonic `Revocations` and build anti-rollback, `BYTECODE_VERSION` integrity gate, `HostProfile::check`, and `ExtensionState::{Running, Trial, Incompatible, Failed}` crash isolation/rollback).
- **Per-Tile Isolated QuickJS `.nshpkg` Host**:
  - Explicitly reject sharing one global `nsh/extensions` `Extensions.activate(api)` JS context across distinct Tiles. Each hosted Tile view runs inside its own isolated `nsh-js` QuickJS context with empty `nsh_core::access::Capabilities` (zero host `fs`, `process`, `network`, or `webview`) and receives only a capability-scoped `aP` handle restricted to its Quartermaster-authorized `/mnt/*` paths.
- **Quartermaster (`q`) `[views]` Facet as Sole Distribution & Grant Owner**:
  - Bind `.nshpkg` extension views into [ADR-0074](../../../docs/adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md)'s unified composable `Package` model via the reserved `[views]` facet so a single `q` package can compose `manuals` + `commands` + `services` + `views` under one TUF/Tap/`q.lock`/Permission-Diff/`allowed_mounts` lifecycle, with zero second package store.
- **Bi-Directional `/mnt/ui/<app>` Semantic Bridge**: Expose an authorized app's `nsh-ui-sdk` `nsh-agent/0.3` bridge (`snapshot`, `query`, `act`, `observe`, fail-closed HMAC `confirmToken`) as an `aP` `FileServer` at `/mnt/ui/<app>` so humans and agents co-operate on live native windows.
- **Agent App Authoring Loop & Two Dogfooded Starter `.nshpkg` Apps**:
  - Ship an `alan-live-app` skill enforcing `nsh check` + `nsh test` + `nsh publish --extension` before launching an app onto the desktop, plus explicit project retention, personal installation and sharing choices.
  - Dogfood two default-installed, uninstallable TSX + `nsh-ui-sdk` Quartermaster `[views]` `.nshpkg` apps: **Workstreams & Spec Tracker** and **Live Metrics & Budget Monitor**.

## Impact

Phase 8 in [ADR-0068](../../../docs/adr/0068-personal-computing-and-composable-intelligence.md).

- Affected components: `apps/alan-gui`, `crates/os-host` (`/mnt/ui/<app>` `FileServer` registration), `crates/service-manager` (Quartermaster composable `[views]` facet lifecycle and verified artifact references), new starter apps under `apps/alan-live-apps/`, and `.agents/skills/alan-live-app/`.
- Architectural authority: [ADR-0067](../../../docs/adr/0067-plan9-fileserver-containers-and-nsh-live-apps.md) (amending [ADR-0064](../../../docs/adr/0064-file-tree-native-alan-gui-direction.md)'s UI-layer windowing boundary) and [ADR-0074](../../../docs/adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md) (Quartermaster unified composable package model and signed distribution).
