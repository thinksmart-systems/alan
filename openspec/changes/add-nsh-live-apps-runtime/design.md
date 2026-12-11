# Design: Plan 9 `rio`-Style Alan Desktop OS UI & `nsh` `.nshpkg` Live Apps Runtime

## 1. Plan 9 `rio`-Style Desktop OS Surface (`Alan.app`)

`Alan.app` replaces a single chat-first stage with a restrained, native multi-window Agent OS desktop per bound project space:

- **OS Top Bar**:
  - Left: project/space switcher (switching between bound project desktops or Quick Chat), live `alan9` status word.
  - Right: active agent/workstream counter, `Needs You` queue indicator, aggregate session token/cost gauge, `⌘K` command & app launcher, and Auto-Tile / Layout actions.
- **Desktop Window Manager (`rio` Layer)**:
  - Each window has a clean native chrome bar (title, source `aP` path pill, minimize/tile, double-click maximize, pop-out to OS window, close).
  - Supports **floating mode** (drag, resize, z-order stacking, snap edges) and **auto-tile mode** (2-up, 3-up, 2x2 grid) within the desktop canvas, plus right-click desktop menu / `⌘K` to open new windows (`Root`, child `Workstream`, `Namespace/Files`, installed `.nshpkg` apps).
  - **Window geometry persistence**: only window frame/layout references persist in `gui-prefs.json`; zero business state is stored outside `alan9`.
- **Fusion Mode (Pop-Out)**:
  - Any desktop window can detach into a standalone native macOS/Linux window via `nsh` multi-window support and re-dock back onto the Alan desktop without interrupting its live `aP` stream.

## 2. Capability-Scoped QuickJS `.nshpkg` Host (`Alan.app`)

- `Alan.app` hosts `.nshpkg` QuickJS bytecode packages leveraging `nsh-core 0.9`'s capability sandbox (`access.rs`) with zero ambient host filesystem, subprocess, or network permissions.
- Host injects a single `alan` capability bridge backed by `AttachClient` (`AgentActorView::Client`) scoped to the app's declared read/write `aP` paths (e.g., `/mnt/metrics/*`, `/mnt/source/openspec/*`, or `/agent/<pid>/*`).
- Packages support both **Ephemeral** lifetime (bound to the active workstream/session) and **Promoted** lifetime (persisted in project `.alan/apps/` or installed via Quartermaster `q`).

## 3. `/mnt/ui/<app>` Bi-Directional Semantic Bridge

- Every `nsh-ui-sdk` app automatically speaks `nsh-agent/0.3` (`snapshot`, `query`, `act`, `observe`, HMAC `confirmToken`).
- `Alan.app` registers a lightweight `UiBridgeFileServer` with the project's `alan9` instance at `/mnt/ui/<app-id>/`:
  - `snapshot.json` (read-only semantic tree)
  - `events` (NDJSON `observe()` stream of human UI interactions)
  - `act` (write JSON action; sensitive actions require fail-closed HMAC `confirmToken` confirmed by the human in the window)

## 4. Agent Authoring Pipeline & Dogfooded Starter Apps

1. Agent writes TSX using `nsh` + `nsh-ui-sdk` (guided by `alan-live-app` skill).
2. Inside its `ExecutionArena` (or sandbox), agent runs `nsh check` (TypeScript 7) and `nsh test` (headless UI verification) and fixes errors before surfacing anything to the user.
3. `nsh build` produces a `.nshpkg` bundle; agent signals `Alan.app` via `aP` to launch it as a native window directly on the project's Alan desktop.
4. Two flagship starter apps are authored with this exact TSX + `nsh-ui-sdk` pipeline and shipped as default-installed, uninstallable `.nshpkg` packages:
   - **`workstreams-plan`**: reads OpenSpec (`proposal.md`, `tasks.md`), Project Ledger, and CoW workstream status.
   - **`live-metrics`**: subscribes to `/mnt/metrics/summary.json` and `/mnt/metrics/events` for live token, cost, budget, and SLO monitoring.
