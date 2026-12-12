# Design: Plan 9 `rio`-Style Alan Desktop OS UI & `nsh` `.nshpkg` Live Apps Runtime

## 1. Plan 9 `rio`-Style Desktop OS Surface (`Alan.app`)

The primary surface is one horizontally scrolling strip of native tiles. A project binding determines the history boundary. A window is a disposable view identified locally by a tile ID. Its Agent destination consists of a host boot ID and a concrete AgentFS path. The same PID can occur on multiple boots.

- The system bar exposes New, the current project, aggregate running and pending counts, and tiling and navigation controls. The optional project rail and Inspector remain available on demand.
- The tag square zooms on click and reorders on drag. Dragging the right edge resizes. Hide retains a map entry. Del removes a view. Neither action detaches a host. A subsequent launch through Quick Open restores or focuses the destination.
- The Dock places a single Quick Open entry at left and a show-desktop glyph at right. Between them an unlabelled miniature of each visible tile occupies the same fraction of the track as its tile on the desktop. The viewport outline follows horizontal scroll. Hover reveals the title, project, source path and boot identity. Hidden windows use a separate compact strip.
- The active Agent view holds the composer, decision controls, Chat, Tape and Changes. Background tiles show the latest owner projections. Draft text, pending mount choices and tab selection follow the Agent destination. New Agent prepares an explicit delegation request to Root for the user to review and send. Only owner-confirmed processes appear as Agents.
- Namespace opens on demand over the existing client attachment. Its history browser filters the owner catalog, previews recovery risks and requires explicit confirmation to launch a new governed host with an explicit rollout ID. The current host and global resume pointer remain intact. Additional grants are never copied.
- Bound projects use the same binding fingerprint before and after automatic mounting. Unattributed historical records cannot be assigned to a project using the common namespace root. The recovered process publishes its retained public dialogue to its own empty tape before readiness without dispatching input.
- Future layout persistence is limited to presentation references in `gui-prefs.json`. Host-native pop-out and package execution are separate follow-up work.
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
