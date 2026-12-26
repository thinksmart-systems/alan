# Spec Delta

## Purpose

Defines the Plan 9 `rio`-style Alan Desktop OS UI (minimal OS top bar, continuously scrolling tiled
multi-window desktop canvas, and Fusion Pop-out), the capability-scoped `nsh` QuickJS `.nshpkg`
live app host, the bi-directional `/mnt/ui/<app>` semantic bridge, the agent authoring verification
gate, and dogfooded starter `.nshpkg` packages.

## ADDED Requirements

### Requirement: `Alan.app` provides a Plan 9 `rio`-style multi-window desktop OS UI with Fusion Pop-out
The desktop SHALL present one horizontally scrolling tiled surface for attached instances. The system bar SHALL expose creation, activity, pending decisions and tiling. Window lifecycle SHALL remain independent of Agent and host lifecycle. Applications SHALL use owner files over `aP` without a companion business database, ambient daemon or embedded PTY.

#### Scenario: Navigate the desktop without opening Namespace
- **WHEN** the user reorders, resizes, scrolls or zooms visible tiles
- **THEN** the Dock mirrors their order and relative widths and outlines the current viewport
- **AND** the thumbnails contain no text and reveal identifying information on hover
- **AND** the user can drag the viewport, focus a tile, or restore a hidden window

#### Scenario: Independent Agent views across boots
- **WHEN** two attached instances expose the same Agent PID
- **THEN** switching via Quick Open preserves each destination's draft and pending mount choices separately
- **AND** hiding or closing a window leaves the process reachable through Quick Open

#### Scenario: Resume from a bound project's history
- **WHEN** the user searches `/agent/history/catalog` and explicitly chooses historical restoration in a separate instance
- **THEN** the service uses the same project identity for indexing, discovery and explicit recovery
- **AND** the GUI starts a separate governed host without forwarding additional mount grants or replacing the active host
- **AND** recovered public dialogue is visible before the next input without replaying earlier effects

#### Scenario: Pop-out detaches a desktop window into a native host OS window
- **WHEN** the user invokes Pop-out on any window on the Alan desktop
- **THEN** that window detaches into an independent native macOS/Linux window backed by the same
  live `aP` session and can re-dock back onto the desktop canvas

### Requirement: `Alan.app` hosts `.nshpkg` Tile views in per-Tile isolated QuickJS contexts
`Alan.app` SHALL load `nsh 0.10.0` `nsh publish --extension` `.nshpkg` Tile views in dedicated per-Tile `nsh-js` QuickJS contexts (never sharing a global `nsh/extensions` `Extensions.activate(api)` context) with empty `nsh_core::access::Capabilities` (zero host `fs`, `process`, `network`, or `webview`) and a capability-scoped `aP` handle restricted to Quartermaster-authorized `/mnt/*` paths.

#### Scenario: Live Tile reads granted `aP` paths and cannot escape sandbox
- **WHEN** a `.nshpkg` Tile view is mounted with read-only access to `/mnt/metrics/*`
- **THEN** the Tile reads `/mnt/metrics/summary.json` and streams `/mnt/metrics/events` cleanly
- **AND** any attempt to read host `$HOME`, spawn processes, open webviews, or open direct network sockets is denied

#### Scenario: Distinct Tiles execute in isolated QuickJS contexts
- **WHEN** two `.nshpkg` Tile views are mounted concurrently with different `/mnt/*` grants
- **THEN** each Tile runs in its own isolated `nsh-js` QuickJS context rather than a shared global `nsh/extensions` context
- **AND** neither Tile can read the other's JS globals, memory, or capability-scoped `aP` handle

### Requirement: Build-time `nshm` base stays separate from `nsh-package` extensions and Quartermaster `[views]`
`nshm` (`nsh add`/`nsh.lock`) SHALL serve strictly as `Alan.app`'s build-time shared module base declared in `HostProfile` (`requires`). Runtime `.nshpkg` views SHALL distribute solely via Quartermaster (`q`) `[views]` packages (unified TUF/Tap/`q.lock`/Permission-Diff/`allowed_mounts`, zero second store) and pass `nsh-package` `TrustStore`, monotonic `Revocations`, `BYTECODE_VERSION`, `HostProfile::check`, and `ExtensionState` crash rollback.

#### Scenario: Incompatible, revoked, or crashing extension view fails closed and rolls back
- **WHEN** a `.nshpkg` view fails `TrustStore` verification, `Revocations`/anti-rollback, `BYTECODE_VERSION`, or `HostProfile::check`, or crashes during `ExtensionState::Trial`
- **THEN** `Alan.app` rejects or transitions the view to `Incompatible`/`Failed` and rolls back safely without affecting the host or sibling Tiles

#### Scenario: Composable Quartermaster package bundles views with manuals and services
- **WHEN** a user installs a signed `q` package combining `manuals`, `services`, and `views`
- **THEN** Quartermaster manages all facets under one `q.lock` entry, Capability Bill, Upgrade Permission-Diff gate, and `allowed_mounts` boundary with zero second package store

### Requirement: Mounted `nsh-ui-sdk` apps project bi-directionally to `/mnt/ui/<app>`
An explicitly enabled `.nshpkg` app SHALL expose its `nsh-agent/0.3`
semantic bridge as an `aP` `FileServer` at `/mnt/ui/<app-id>/` for authorized peers with `snapshot.json`, `query`, streaming
`events`, and `act` with fail-closed HMAC `confirmToken` gating for sensitive actions.

#### Scenario: Human click notifies agent and sensitive agent action requires confirmation
- **WHEN** a human selects an item or filter in a mounted `.nshpkg` window
- **THEN** `/mnt/ui/<app-id>/events` emits the corresponding NDJSON semantic event to authorized subscribers
- **AND** when an agent writes a sensitive action to `/mnt/ui/<app-id>/act`, execution blocks until
  a trusted Host prompt confirms the exact action and issues a single-use token

### Requirement: Agent-grown apps pass `nsh check` and `nsh test` before surfacing and starter apps dogfood `.nshpkg`
Agent-generated TSX extension views SHALL pass pinned `nsh check`, headless `nsh test`, and `nsh publish --extension` before launching onto the Alan desktop, and the flagship Workstreams/Spec Tracker and Live Metrics apps SHALL ship as default-installed, uninstallable Quartermaster `[views]` `.nshpkg` packages using the same TSX + `nsh-ui-sdk` stack.

#### Scenario: Failing TSX app is caught before reaching the user
- **WHEN** an agent generates a TSX app with a type error or failing headless UI test
- **THEN** `nsh check` or `nsh test` rejects the build inside the sandbox before `.nshpkg` mounting
- **AND** repair attempts stay within budget and a failed build remains unavailable

### Requirement: Live actions preserve human authority

The bridge SHALL bind actions to the current boot, app instance, actor, target, arguments and snapshot revision. Sensitive actions SHALL require expiring single-use confirmation. The service owner SHALL revalidate authority and record the result.

#### Scenario: The view changes before act
- **WHEN** a guest tries to approve itself, a token is replayed or a human changes the target
- **THEN** reject the action before dispatch and require a fresh snapshot and any required human confirmation

### Requirement: Package retention confers no authority

The launcher SHALL verify the tested artifact digest, manifest and runtime compatibility, enforce CPU and memory limits and revoke handles on termination. Keep for Project, Install for Me and sharing SHALL be explicit separate operations.

#### Scenario: A retained package changes
- **WHEN** an update changes code or requested access
- **THEN** block automatic activation, verify the new artifact and obtain authorization for added scope without carrying over the old session

#### Scenario: User removes a starter app
- **WHEN** the user removes a view package
- **THEN** revoke its handles and remove its launch entry while preserving underlying Workstreams and evidence
