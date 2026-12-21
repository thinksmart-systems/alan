# File-tree-native Alan GUI direction (native nsh companion)

Status: partially implemented. ADRs 0067 and 0068 amend the original layout and sequencing.
Expands [ADR-0062](0062-project-workstreams-ledger-and-stateful-cron-streams.md) §8 while
preserving [ADR-0027](0027-north-star-capability-map.md),
[ADR-0045](0045-local-hosts-attach-over-ap-unix-sockets.md),
[ADR-0047](0047-closing-an-agent-view-only-detaches.md),
[ADR-0054](0054-retire-desktop-client-prefer-terminal-hosts.md),
[ADR-0061](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md), and
[ADR-0063](0063-actor-fileserver-multi-writer-and-event-supervision.md).
The standalone implementation lives in [apps/alan-gui](../../apps/alan-gui/).

## Context

The 2026 Agentic Development Environment (ADE) landscape reflects a shared shift: developers
are moving from supervising a single synchronous coding chat to orchestrating concurrent,
long-running Agent Processes. Existing ADE products cluster around four architectural
patterns, each carrying distinct structural trade-offs:

1. **Parallel worktree orchestrators (e.g., Conductor)**: provide strong diff and execution
   observability across isolated `git worktree` checkouts, but remain single-player
   Human-in-the-Loop thread babysitters with weak cross-task continuity.
2. **Issue-board multi-agent platforms (e.g., Multica)**: establish durable ticket lifecycles
   and reusable team skills, but introduce heavy server, database, and kanban ceremony for
   individual daily workflows.
3. **Chat-first multi-agent workspaces (e.g., Raft)**: reduce management friction through
   channels and threads, but suffer always-on group-chat token amplification and weak
   structured observability at code boundaries.
4. **Hybrid group-chat + isolated worktree task board + global supervisor models (e.g., Eta)**:
   combine chat alignment with worktree task boards and a cross-project supervisor, but expose
   structural split-brain friction across the chat/task boundary (missing conversation context
   inside isolated tasks, ambiguous `@mention` and wake semantics, ad-hoc state machines) and
   rely on an ambient cross-project supervisor.

Alan already possesses a cleaner substrate on `main`: `alan9` namespaces, `/proc` and
`/agent/<pid>` process views, M8 Project Workstreams and read-only Project Ledger
([ADR-0062](0062-project-workstreams-ledger-and-stateful-cron-streams.md)), `routefs`
cross-stream handoffs, single-writer `memfs`, Tier-3 native OS Copy-on-Write (`clonefile(2)` /
`FICLONE` with `git worktree` fallback) and `branchfs` isolation, plus Wave 2
([ADR-0063](0063-actor-fileserver-multi-writer-and-event-supervision.md)) mount-time
`AgentActorView::Client` write boundaries, `OpenMode::WriteExclusive` leases, and event-driven
`/proc/<pid>/wait` supervision.

Equally important, Alan's interaction model is **Human-in-the-End (HITE)**:
`Human Defines -> Agent Executes -> Human Owns`. Normal reversible work runs silently inside
confined OS sandboxes, explicit Host Mount grants, `ConfinedSmart` posture, and `task_budget`
limits; human attention is reserved for commit boundaries, exceptions (`Yield`), and evidence
verification. One remaining daily-use friction in `alan9` is explicit boundary ergonomics
(authorizing Host Mounts and inspecting active namespace boundaries without loosening security).
A well-scoped GUI solves that friction directly without reviving a terminal emulator or an
anthropomorphic chat room.

## Decisions

### 1. Calm HITE Control Plane on `nsh`, not a Terminal Shell or Group-Chat Room

`Alan.app` is a pure-Rust `nsh` desktop workbench centered on exception-driven human
oversight, boundary ergonomics, and evidence verification.

- **Not a terminal host**: `Alan.app` does not embed a PTY emulator, tab manager, or split-pane
  host (preserving [ADR-0054](0054-retire-desktop-client-prefer-terminal-hosts.md)). Ordinary
  POSIX/VT terminals remain first-class hosts for terminal-native work.
- **Not a simulated human company**: `Alan.app` does not model agents as persona avatars in
  group-chat rooms exchanging `@mention` messages, nor does it introduce a cross-project
  supervisor.

### 2. File-Tree-Native Iron Law and Symmetric TUI/GUI Coexistence

Per [ADR-0027](0027-north-star-capability-map.md) and
[ADR-0062](0062-project-workstreams-ledger-and-stateful-cron-streams.md) §8, `Alan.app` holds
zero private business database and uses zero side-channel RPC APIs:

- **Pure `aP` file projection**: every panel projects strictly from `aP` file surfaces
  (`/proc`, `/agent/root`, `/agent/<pid>`, `requests/*`, `/mnt/mem`, `/mnt/route/log`,
  `inbox/*`, and Project Ledger) under `AgentActorView::Client` (write-open restricted to
  `io/input`, `machine/ctl`, and `requests/<id>/response` per
  [ADR-0063](0063-actor-fileserver-multi-writer-and-event-supervision.md)) and event-driven
  waits (`/proc/<pid>/wait`, `/agent/<pid>/events`).
- **App-Hosted Multi-Root without a background daemon**: `Alan.app` bundles the official
  `alan` CLI alongside `Alan.app/Contents/MacOS/Alan` (the remote installer links `~/.local/bin/alan`
  to the bundled binary, mirroring M3's one-step install). An explicit launch or first submission
  starts an isolated `alan host serve --cwd <dir>` child process (keeping its stdin pipe open
  for graceful checkpoint & shutdown on stop or `⌘Q`, without pulling `alan-os-host` into the
  App's Cargo graph) and attaches over `aP`. Closing a GUI window (`⌘W` / red button) hides the
  window while keeping App-hosted projects running (`keep_alive_on_close: true`); quitting (`⌘Q`)
  prompts if managed runs are active, then flushes checkpoints and closes managed `host serve`
  pipes cleanly while only detaching externally owned terminal instances. No always-on `aland` or
  `launchd` background daemon is introduced.
- **Symmetric terminal attach**: each hosted `alan9` instance exposes its local `aP` Unix
  socket ([ADR-0045](0045-local-hosts-attach-over-ap-unix-sockets.md)) so any ordinary
  terminal can `alan attach` into the exact same live Root or child Agent Process as a
  non-owning client.

### 3. One desktop with independent views

Use one continuous horizontally scrolling tiled desktop. The system bar
exposes activity and blocking decisions, the Dock maps window positions,
and Quick Open discovers work even without a tile. Let users open Namespace
on demand. The Agent view focuses on its task, pending input, results and
evidence. Keep Settings and administrative actions out of the conversation.
Preserve aP ownership, symmetric terminal attachment and the separate
presentation and trusted control channels. See [ADR-0068](0068-personal-computing-and-composable-intelligence.md).

### Product readiness direction

On a fresh ordinary launch, show Welcome in its own tile. Closing it opens
the ordinary Agent draft. Preserve explicit launch targets, existing preferences
and restored work. Let people connect a model and choose a project as needed
without installing an external client. Keep the draft across cancellation and retry.
Discover minimal Host metadata before explicit attachment. Keep guidance with
the draft and pair takeover and hand-back with the external control status.
Offer the same actions in Quick Open. Keep the tag stable while typing. Follow [ADR-0071](0071-revocable-agent-delegation.md).

### 4. Coexistence with Vertical Alan Apps

Purpose-built vertical Alan Apps (such as `M3` and `SuperReader`) keep their domain-native
UX with app-owned adapters via the [thin aP SDK](0069-app-fileserver-and-thin-ap-client.md). `Alan.app` serves as the
personal computing workbench for cross-project workstreams, explicit boundaries, Memory
Stores, Quartermaster `q` packages, LLM Connections, and HITE exception triage—never forcing
vertical domain workflows into generic chat.

### 5. Delivery

Follow the ADR-0068 delivery map. Desktop progress cannot establish the
separate observation or qualification gates in the personal daily-use roadmap.

## Explicit Non-Goals

- No embedded PTY terminal emulator or management of unrelated Host windows.
- No always-on background `aland` daemon.
- No anthropomorphic multi-agent group chat rooms or `@mention` coordination theater.
- No machine-wide God Root or cross-project "Captain" supervisor.
- No private GUI business database or non-file side-channel RPC API.
- No mandatory GUI dependency; standard-terminal CLI/TUI remains a first-class surface.

## Alternatives and Consequences

- **Multi-agent group-chat ADE (Raft / Eta style)**: rejected; introduces chat-vs-task
  split-brain, persona coordination noise, and background token amplification that conflict
  with HITE and single-Root `routefs` clarity.
- **Team kanban / ticket-board ADE (Multica style)**: rejected; adds unnecessary server and
  ticket-workflow overhead for a local-first personal computing environment.
- **Rebuilding a terminal-host shell (retired Alan for macOS)**: rejected per
  [ADR-0054](0054-retire-desktop-client-prefer-terminal-hosts.md); mixes PTY presentation
  lifecycle with agent semantics.
- **Terminal-only forever**: rejected as an artificial ceiling; keeping the CLI/TUI primary
  while adding a file-tree-native `nsh` workbench later lets visual diffs, drag-and-drop Host
  Mounts, and cross-project HITE triage complement terminal work without architectural drift.
  The trade-off is maintaining strict `aP`-only discipline in `Alan.app` so GUI features never
  leak private state outside `alan9`.

## References

- [ADR-0027: North Star Capability Map](0027-north-star-capability-map.md)
- [ADR-0054: Retire the desktop client and prefer existing terminal hosts](0054-retire-desktop-client-prefer-terminal-hosts.md)
- [ADR-0061: Terminal-native Alan, OS-boundary security, Quartermaster and first-party providers](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md)
- [ADR-0062: Project workstreams, read-only ledger auto-load, routefs handoff and stateful cron streams](0062-project-workstreams-ledger-and-stateful-cron-streams.md)
- [ADR-0063: Actor-isolated FileServers, multi-writer boundaries, and event-driven process supervision](0063-actor-fileserver-multi-writer-and-event-supervision.md)
- [Personal daily-use roadmap](../../openspec/changes/qualify-personal-daily-development/roadmap.md)
