# Design: `nsh` `.nshpkg` Live Apps Runtime & `/mnt/ui/<app>` Bridge

## 1. Capability-Scoped QuickJS `.nshpkg` Host (`Alan.app`)

- `Alan.app` hosts `.nshpkg` QuickJS bytecode packages without granting raw OS filesystem, process spawn, or network APIs to guest TSX code.
- Host injects a single `alan` capability bridge backed by `AttachClient` (`AgentActorView::Client`) scoped to the app's declared read/write `aP` paths (for example read-only `/mnt/metrics/*` and `/mnt/source/openspec/*`, or workstream-scoped `/agent/<pid>/*`).
- Packages support both **Ephemeral** lifetime (bound to the active workstream/session) and **Promoted** lifetime (persisted in project `.alan/apps/` or installed via Quartermaster `q`).

## 2. Dual Presentation Modes (Preserving ADR-0064 Iron Laws)

- **Fusion Mode (Host-Native)**:
  - A live app opens as a Canvas tab next to `Chat | Tape` or pops out into a standalone native OS window via `nsh` multi-window support.
- **Independent Canvas Mode (Project Tiling Workbench)**:
  - Toggleable per-project multi-pane layout inside `Alan.app` (2-up, 3-up, or 2x2 grid) hosting any mix of Root/Workstream Canvas and mounted `.nshpkg` live apps, with one-click focus/zoom and layout persistence in `gui-prefs.json` (UI layout references only; zero business state).

## 3. `/mnt/ui/<app>` Bi-Directional Semantic Bridge

- Every `nsh-ui-sdk` app automatically speaks `nsh-agent/0.3` (`snapshot`, `query`, `act`, `observe`, HMAC `confirmToken`).
- `Alan.app` registers a lightweight `UiBridgeFileServer` with the project's `alan9` instance at `/mnt/ui/<app-id>/`:
  - `snapshot.json` (read-only semantic tree)
  - `events` (NDJSON `observe()` stream of human UI interactions)
  - `act` (write JSON action; sensitive actions require fail-closed HMAC `confirmToken` confirmed by the human in UI)

## 4. Agent Authoring Pipeline & Dogfooded Starter Apps

1. Agent writes TSX using `nsh` + `nsh-ui-sdk` (guided by `alan-live-app` skill).
2. Inside its `ExecutionArena` (or sandbox), agent runs `nsh check` (TypeScript 7) and `nsh test` (headless UI verification) and fixes errors before surfacing anything to the user.
3. `nsh build` produces a `.nshpkg` bundle; agent signals `Alan.app` via `aP` to mount and display it.
4. Two flagship starter apps are authored with this exact TSX + `nsh-ui-sdk` pipeline and shipped as default-installed, uninstallable `.nshpkg` packages:
   - **`workstreams-plan`**: reads OpenSpec (`proposal.md`, `tasks.md`), Project Ledger, and CoW workstream status.
   - **`live-metrics`**: subscribes to `/mnt/metrics/summary.json` and `/mnt/metrics/events` for live token, cost, budget, and SLO monitoring.
