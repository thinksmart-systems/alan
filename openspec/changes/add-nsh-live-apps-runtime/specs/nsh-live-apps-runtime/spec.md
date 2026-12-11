# Spec Delta

## Purpose

Defines the Plan 9 `rio`-style Alan Desktop OS UI (minimal OS top bar, floating/auto-tiled
multi-window desktop canvas, and Fusion Pop-out), the capability-scoped `nsh` QuickJS `.nshpkg`
live app host, the bi-directional `/mnt/ui/<app>` semantic bridge, the agent authoring verification
gate, and dogfooded starter `.nshpkg` packages.

## ADDED Requirements

### Requirement: `Alan.app` provides a Plan 9 `rio`-style multi-window desktop OS UI with Fusion Pop-out
Opening a project in `Alan.app` SHALL present a native OS top bar and multi-window desktop canvas
hosting concurrent windows (Root/Workstream sessions, Namespace/Files inspectors, and `.nshpkg`
apps) with drag, resize, z-order focus, double-click maximize, auto-tiling, and one-click Pop-out
into independent host OS windows, while preserving pure `aP`, zero private DB, zero ambient daemon,
and no embedded PTY.

#### Scenario: User operates multiple concurrent windows on the Alan project desktop
- **WHEN** the user opens a project space in `Alan.app`
- **THEN** the OS top bar shows space switching, live status, `Needs You` count, and usage
- **AND** the user can open, drag, resize, double-click maximize, or auto-tile Root, Workstream,
  Plan, Metrics, and agent-grown `.nshpkg` windows simultaneously on the desktop canvas

#### Scenario: Pop-out detaches a desktop window into a native host OS window
- **WHEN** the user invokes Pop-out on any window on the Alan desktop
- **THEN** that window detaches into an independent native macOS/Linux window backed by the same
  live `aP` session and can re-dock back onto the desktop canvas

### Requirement: `Alan.app` hosts `.nshpkg` live apps with capability-scoped `aP` access only
`Alan.app` SHALL load `nsh` QuickJS `.nshpkg` packages inside a sandboxed host with zero ambient
host filesystem, subprocess, or network permissions, and SHALL expose data exclusively through a
capability-scoped `aP` bridge bound to the app's explicitly granted namespace paths.

#### Scenario: Live app reads granted `aP` paths and cannot escape sandbox
- **WHEN** an agent-generated `.nshpkg` app is mounted with read-only access to `/mnt/metrics/*`
- **THEN** the app reads `/mnt/metrics/summary.json` and streams `/mnt/metrics/events` cleanly
- **AND** any attempt to read host `$HOME`, spawn processes, or open direct network sockets is denied

### Requirement: Mounted `nsh-ui-sdk` apps project bi-directionally to `/mnt/ui/<app>`
Every mounted `.nshpkg` app built with `nsh-ui-sdk` SHALL automatically mount its `nsh-agent/0.3`
semantic bridge as an `aP` `FileServer` at `/mnt/ui/<app-id>/` exposing `snapshot.json`, streaming
`events`, and `act` with fail-closed HMAC `confirmToken` gating for sensitive actions.

#### Scenario: Human click notifies agent and sensitive agent action requires confirmation
- **WHEN** a human selects an item or filter in a mounted `.nshpkg` window
- **THEN** `/mnt/ui/<app-id>/events` emits the corresponding NDJSON semantic event to listening agents
- **AND** when an agent writes a sensitive action to `/mnt/ui/<app-id>/act`, execution blocks until
  the human approves the HMAC `confirmToken` in the window

### Requirement: Agent-grown apps pass `nsh check` and `nsh test` before surfacing and starter apps dogfood `.nshpkg`
Agent-generated TSX apps SHALL pass `nsh check` and headless `nsh test` before launching onto the
Alan desktop, and the flagship Workstreams/Spec Tracker and Live Metrics apps SHALL ship as
default-installed, uninstallable `.nshpkg` packages written with the same TSX + `nsh-ui-sdk` stack.

#### Scenario: Failing TSX app is caught before reaching the user
- **WHEN** an agent generates a TSX app with a type error or failing headless UI test
- **THEN** `nsh check` or `nsh test` rejects the build inside the sandbox before `.nshpkg` mounting
- **AND** the agent repairs the app until both checks pass before launching it on the Alan desktop
