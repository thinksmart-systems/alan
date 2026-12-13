# file-tree-native-alan-gui Specification

## Purpose

Define how the native desktop attaches to Alan through aP, preserves the
identity of a target across asynchronous operations and manages the
lifetime of the Hosts it owns.

## Requirements

### Requirement: Alan GUI projects exclusively over aP without private runtime state
`Alan.app` SHALL operate purely as a native `aP` projection and governed client surface under `AgentActorView::Client`, keeping `/proc/<pid>`, AgentFS, rollouts/checkpoints, and `alan-os-host::EmbeddedAlan` as the sole runtime authorities with no private business database, no embedded PTY, no ambient background daemon, and no direct System Store host-path access.

#### Scenario: Closing window vs quitting host-managed App
- **WHEN** a user closes the `Alan.app` window (`⌘W` or close button) vs explicitly quitting `Alan.app` (`⌘Q`)
- **THEN** closing the window keeps `Alan.app` and its app-hosted `alan host serve` projects running (`keep_alive_on_close`)
- **AND** quitting prompts if any managed project is actively running, then closes managed `host serve` stdin pipes for graceful checkpoint/shutdown while only detaching externally owned terminal instances without claiming persistence if shutdown fails

#### Scenario: Terminal attach targets active Focus via host runtime directory
- **WHEN** the user invokes terminal handoff for the active Focus (`/agent/root` or `/agent/<pid>`)
- **THEN** the GUI prepares `alan attach --runtime-dir <dir> --agent <path>` from validated Host metadata rather than interpolating projected text into a shell or relying on an unsupported socket flag

### Requirement: Desktop discloses client scope and attention
The desktop SHALL expose explicit attachment, pending decisions and source-backed evidence without requiring a permanent inspector. Quick Open SHALL preserve all approval gates.

#### Scenario: Live companion lists instances but attaches only on explicit selection
- **WHEN** `Alan.app` scans for running instances
- **THEN** it lists only runtime directories whose `host.json` is owned by the user, private (`0600`), `ready`, protocol ≥ 4 and backed by a live pid, never attaching until the user selects one (or passes `--attach <runtime-dir>`)
- **AND** an attached view keeps `alan9` X-Ray collapsed by default, cites namespace source paths (never host backing paths), and treats `alan attach…` as a copyable command without spawning a host or terminal

#### Scenario: Needs You separates human decisions from Inbox and keeps unavailable panels distinct
- **WHEN** `Alan.app` renders pending `requests/*`, `inbox/*` digests, and disconnected or unbacked projections
- **THEN** human approval requests stay separated from passive `Inbox` digests, disconnected projects or missing owner contracts render explicit unavailable/read-only state rather than synthetic zeroes or fake write actions, and credential secrets are never displayed or logged

### Requirement: Standalone desktop package builds offline outside CLI workspace
The `apps/alan-gui/` Rust package SHALL build and verify offline against the package’s pinned `nsh` macOS crates without adding GUI dependencies to Alan's root `Cargo.toml`, `Cargo.lock`, or `crates/`.

#### Scenario: Offline checks pass cleanly on macOS without root workspace changes
- **WHEN** a developer runs `cargo check --offline --locked`, `cargo test --offline --locked`, and `CARGO_NET_OFFLINE=true nsh check` inside `apps/alan-gui/`
- **THEN** all checks succeed with dependencies provisioned and without network access while Alan's root workspace files and architecture/source-size gates remain unaffected

### Requirement: Lifecycle covers all managed work

The desktop SHALL use one activity projection per boot across the system bar, Quit and Stop Host. It SHALL distinguish managed work from independently owned clients.

#### Scenario: Exit while a child works and the main window is hidden
- **WHEN** a managed Root is idle and a child is running, queued, waiting on a decision or waiting for an event
- **THEN** Quit or stopping that Host surfaces the affected work even with no visible window
- **AND** stale or partial peer coverage cannot establish idle, and cancellation leaves the hosts running

#### Scenario: Shutdown cannot prove persistence
- **WHEN** the user confirms Quit and a managed Host times out, exits unsuccessfully or cannot flush a checkpoint or delivery
- **THEN** stop admission, request graceful shutdown, retain failure information and report unconfirmed outcomes before exit
- **AND** neither pending approvals nor queued inputs are promised durable or silently resubmitted
- **AND** no detached worker remains and external terminal Hosts are only detached

### Requirement: Target identity survives asynchronous operations

The client SHALL pin each submission, response, stop, continue and rollback to its intended boot and concrete Process, preserving request, submission and checkpoint identities where applicable.

#### Scenario: Same directory and PID, different boots
- **WHEN** another boot becomes live first, the Root changes or the user switches focus before dispatch
- **THEN** only the original launch operation can claim its pending input and mounts
- **AND** stale targets fail visibly without retargeting, and rejected input returns to its own draft

#### Scenario: One child exits or observation fails
- **WHEN** the selected child's tape disappears or peer enumeration is incomplete
- **THEN** reconcile against Process lifecycle, preserve live siblings and distinguish partial coverage from an empty list
- **AND** expose pending, active, paused and uncertain submissions by ID without replaying uncertain writes
