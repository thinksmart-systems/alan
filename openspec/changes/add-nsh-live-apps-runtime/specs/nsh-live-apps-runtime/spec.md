# Spec Delta

## Purpose

Defines the capability-scoped `nsh` QuickJS `.nshpkg` live app host in `Alan.app`, dual Fusion and
Project Tiling presentation modes, the bi-directional `/mnt/ui/<app>` semantic bridge, the
agent authoring verification gate, and dogfooded starter `.nshpkg` packages.

## ADDED Requirements

### Requirement: `Alan.app` hosts `.nshpkg` live apps with capability-scoped `aP` access only
`Alan.app` SHALL load `nsh` QuickJS `.nshpkg` packages inside a sandboxed host with zero ambient
host filesystem, subprocess, or network permissions, and SHALL expose data exclusively through a
capability-scoped `aP` bridge bound to the app's explicitly granted namespace paths.

#### Scenario: Live app reads granted `aP` paths and cannot escape sandbox
- **WHEN** an agent-generated `.nshpkg` app is mounted with read-only access to `/mnt/metrics/*`
- **THEN** the app reads `/mnt/metrics/summary.json` and streams `/mnt/metrics/events` cleanly
- **AND** any attempt to read host `$HOME`, spawn processes, or open direct network sockets is denied

### Requirement: `Alan.app` supports both Fusion and Project Tiling modes without breaking Alan iron laws
`Alan.app` SHALL allow each mounted live app to dock inside the Canvas, pop out into an independent
native OS window (Fusion Mode), or tile alongside other project views in a multi-pane Project Tiling
layout (Independent Canvas Mode), while maintaining pure `aP` state, zero private business database,
zero ambient daemon, and no embedded PTY.

#### Scenario: User tiles conversation, plan, and metrics views for one project
- **WHEN** the user activates Project Tiling mode for an open project
- **THEN** `Alan.app` displays the project's Root view alongside mounted `.nshpkg` apps in one grid
- **AND** popping any tile out opens it as an independent native OS window backed by the same `aP` session

### Requirement: Mounted `nsh-ui-sdk` apps project bi-directionally to `/mnt/ui/<app>`
Every mounted `.nshpkg` app built with `nsh-ui-sdk` SHALL automatically mount its `nsh-agent/0.3`
semantic bridge as an `aP` `FileServer` at `/mnt/ui/<app-id>/` exposing `snapshot.json`, streaming
`events`, and `act` with fail-closed HMAC `confirmToken` gating for sensitive actions.

#### Scenario: Human click notifies agent and sensitive agent action requires confirmation
- **WHEN** a human selects an item or filter in a mounted `.nshpkg` app
- **THEN** `/mnt/ui/<app-id>/events` emits the corresponding NDJSON semantic event to listening agents
- **AND** when an agent writes a sensitive action to `/mnt/ui/<app-id>/act`, execution blocks until
  the human approves the HMAC `confirmToken` in the UI

### Requirement: Agent-grown apps pass `nsh check` and `nsh test` before surfacing and starter apps dogfood `.nshpkg`
Agent-generated TSX apps SHALL pass `nsh check` and headless `nsh test` before mounting into
`Alan.app`, and the flagship Workstreams/Spec Tracker and Live Metrics apps SHALL ship as
default-installed, uninstallable `.nshpkg` packages written with the same TSX + `nsh-ui-sdk` stack.

#### Scenario: Failing TSX app is caught before reaching the user
- **WHEN** an agent generates a TSX app with a type error or failing headless UI test
- **THEN** `nsh check` or `nsh test` rejects the build inside the sandbox before `.nshpkg` mounting
- **AND** the agent repairs the app until both checks pass before presenting it in `Alan.app`
