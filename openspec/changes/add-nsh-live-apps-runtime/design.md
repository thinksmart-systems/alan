# Design: Plan 9 `rio`-Style Alan Desktop OS UI & `nsh` `.nshpkg` Live Apps Runtime

## 1. Plan 9 `rio`-Style Desktop OS Surface (`Alan.app`)

The primary surface is one horizontally scrolling strip of native tiles. A project binding determines the history boundary. A window is a disposable view identified locally by a tile ID. Its Agent destination consists of a host boot ID and a concrete AgentFS path. The same PID can occur on multiple boots.

- The system bar exposes New, the current project, aggregate running and pending counts, and tiling and navigation controls. The optional project rail and Inspector remain available on demand.
- The tag square zooms on click and reorders on drag. Dragging the right edge resizes. Hide retains a map entry. Del removes a view. Neither action detaches a host. A subsequent launch through Quick Open restores or focuses the destination.
- The Dock places a single Quick Open entry at left and a show-desktop glyph at right. Between them an unlabelled miniature of each visible tile occupies the same fraction of the track as its tile on the desktop. The viewport outline follows horizontal scroll. Hover reveals the title, project, source path and boot identity. Hidden windows use a separate compact strip.
- The active Agent view holds the composer, decision controls, Chat, Tape and Changes. Background tiles show the latest owner projections. Draft text, pending mount choices and tab selection follow the Agent destination. New opens an unbound view. New Agent sends a deliberate independent creation request to Root and exposes the pending or refused state. Only owner-confirmed processes appear as Agents.
- Namespace opens on demand over the existing client attachment. Follow phase 2 for focus, lease-based continuation and fork. The history browser filters the owner catalog and previews recovery risks. Explicit historical restore may launch a separate governed Host with an explicit rollout ID after confirmation. The current host and global resume pointer remain intact. Additional grants are never copied.
- Bound projects use the same binding fingerprint before and after automatic mounting. Unattributed historical records cannot be assigned to a project using the common namespace root. The recovered process publishes its retained public dialogue to its own empty tape before readiness without dispatching input.
- Future layout persistence is limited to presentation references in `gui-prefs.json`. Host-native pop-out and package execution are separate follow-up work.
- **Fusion Mode (Pop-Out)**:
  - Any desktop window can detach into a standalone native macOS/Linux window via `nsh` multi-window support and re-dock back onto the Alan desktop without interrupting its live `aP` stream.

## 2. `nshm` Shared Base, `nsh-package` Extensions, Per-Tile Isolated QuickJS Host, and Quartermaster `[views]`

- **Build-time `nshm` vs runtime `.nshpkg` extensions**: `nshm` (`nsh add` / `nsh.lock`, e.g., `nsh-ui-sdk` and shared Alan UI/`aP` modules) is strictly a **build-time shared module base** compiled with `Alan.app` and declared in `HostProfile` (`requires`). `Alan.app` never uses `nshm` as a runtime plugin installer.
- **Runtime `.nshpkg` extension verification (`nsh 0.10.0`)**: Runtime-installable Tile views are packaged via `nsh publish --extension` (`--host`, `--api`, `activate(api)`) and loaded through `nsh-package`:
  - `TrustStore` enforces two-level Ed25519 verification (offline root key certifying release signing keys).
  - Monotonic `Revocations` and build-number checks prevent key reuse and rollback attacks.
  - `BYTECODE_VERSION` integrity checks and `HostProfile::check` verify exact QuickJS bytecode and shared-module ABI alignment before loading.
  - `ExtensionState::{Running, Trial, Incompatible, Failed}` isolates startup/runtime crashes and rolls back failed updates without disturbing `Alan.app` or sibling Tiles.
- **Per-Tile isolated `nsh-js` QuickJS context (critical security boundary)**: `Alan.app` explicitly rejects sharing one global `nsh/extensions` `Extensions.activate(api)` JS context across distinct Tiles. Every hosted Tile view executes in its own isolated `nsh-js` QuickJS context initialized with empty `nsh_core::access::Capabilities` (zero host `fs`, `process`, `network`, or `webview`) and receives only a capability-scoped `aP` handle backed by `AttachClient` (`AgentActorView::Client`) restricted to its Quartermaster-authorized `/mnt/*` paths (the intersection of declared paths, explicit grants, and current Client access such as `/mnt/metrics/*`, `/mnt/source/openspec/*`, or `/agent/<pid>/*`).
- **Quartermaster (`q`) `[views]` facet as sole distribution & grant owner ([ADR-0074](../../../docs/adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md))**: `.nshpkg` extension views bind into ADR-0074's unified composable `Package` model via the reserved `[views]` facet so a single `q` package composes `manuals` + `commands` + `services` + `views` under one TUF/Tap/`q.lock`/Permission-Diff/`allowed_mounts` lifecycle, with zero second package store. Keep domain state with one owner; views can be replaced or removed without losing work.
- Launch ephemeral views scoped to a session. **Keep for Project** records a verified artifact reference in project-scoped System Store metadata. **Install for Me** routes through Quartermaster (`q`) `[views]`. Neither loads arbitrary project scripts or persists grants. Packaging and sharing require separate explicit authorization and a review of included data.

## 3. `/mnt/ui/<app>` Bi-Directional Semantic Bridge

- Require the pinned guest SDK to pass `nsh-agent/0.3` protocol tests (`snapshot`, `query`, `act`, `observe`, HMAC `confirmToken`) against `Alan.app`'s `HostProfile`.
- For authorized observers only, `Alan.app` registers a lightweight `UiBridgeFileServer` with the project's `alan9` instance at `/mnt/ui/<app-id>/`:
  - `snapshot.json` (read-only semantic tree)
  - `query` (bounded semantic lookup at the current version)
  - `events` (NDJSON `observe()` stream of human UI interactions)
  - `act` (write JSON action. The trusted Host issues a short-lived, single-use HMAC `confirmToken` for a human-confirmed sensitive action)

## 4. Agent Authoring Pipeline & Dogfooded Starter Apps

1. Agent writes TSX using `nsh 0.10.0` + `Alan.app`'s `nshm`-provided `nsh-ui-sdk` base (guided by `alan-live-app` skill), exporting `activate(api)` for the extension entrypoint.
2. Inside the isolation boundary verified in phase 7, agent runs `nsh check` (TypeScript 7) and `nsh test` (headless UI verification) and fixes errors before surfacing anything to the user.
3. Package via `nsh publish --extension` (`--host`, `--api`) against pinned compiler, `BYTECODE_VERSION`, and `HostProfile` declarations. Record source, Quartermaster `[views]` manifest, validation evidence, and artifact digest. The launcher rechecks `nsh-package` signatures, `Revocations`, `HostProfile::check`, and requested `/mnt/*` grants at activation, including after updates.
4. Two flagship starter apps are authored with this exact TSX + `nsh-ui-sdk` extension pipeline and shipped as default-installed, uninstallable Quartermaster `q` `[views]` `.nshpkg` packages:
   - **`workstreams-plan`**: reads OpenSpec (`proposal.md`, `tasks.md`), Project Ledger, and CoW workstream status.
   - **`live-metrics`**: subscribes to `/mnt/metrics/summary.json` and `/mnt/metrics/events` for live token, cost, budget, and SLO monitoring.
