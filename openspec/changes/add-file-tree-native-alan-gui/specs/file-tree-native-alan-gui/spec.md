# Spec Delta

## ADDED Requirements

### Requirement: Alan GUI projects exclusively over aP without private runtime state
`Alan.app` SHALL operate purely as a native `aP` projection and governed client surface under `AgentActorView::Client`, keeping `/proc/<pid>`, AgentFS, rollouts/checkpoints, and `alan-os-host::EmbeddedAlan` as the sole runtime authorities with no private business database, no embedded PTY, no ambient background daemon, and no direct System Store host-path access.

#### Scenario: Closing window vs quitting host-managed App
- **WHEN** a user closes the `Alan.app` window for a host-managed project vs explicitly quitting `Alan.app`
- **THEN** closing the window only detaches the view without stopping running Agent Processes
- **AND** quitting stops new submissions and invokes Host checkpoint and shutdown (or detaches only for externally owned instances) without claiming persistence if shutdown fails

#### Scenario: Terminal attach targets active Focus via host runtime directory
- **WHEN** the user invokes terminal handoff for the active Focus (`/agent/root` or `/agent/<pid>`)
- **THEN** the GUI prepares `alan attach --runtime-dir <dir> --agent <path>` from validated Host metadata rather than interpolating projected text into a shell or relying on an unsupported socket flag

### Requirement: Workbench organizes three zones plus command palette with honest evidence boundaries
The `Alan.app` workbench SHALL present a left navigation rail (`Needs You`, `Inbox`, `Projects`), a center `Root + Workstreams` canvas with HITE approval cards, progress plans, and evidence disclosures, a default-collapsed right `alan9` X-Ray inspector, and a `⌘K` command palette that cannot bypass approvals or simulate unsupported mutations.

#### Scenario: Phase 0 static preview declares illustrative fixture boundary
- **WHEN** `apps/alan-gui` renders in Phase 0 static preview mode
- **THEN** UI labels and `README.md` identify the view as fixture-only and read-only, display namespace source paths (never host backing paths), keep `alan9` X-Ray collapsed by default, and treat `alan attach…` as command preview without spawning a host or terminal

#### Scenario: Needs You separates human decisions from Inbox and keeps unavailable panels distinct
- **WHEN** `Alan.app` renders pending `requests/*`, `inbox/*` digests, and disconnected or unbacked projections
- **THEN** human approval requests stay separated from passive `Inbox` digests, disconnected projects or missing owner contracts render explicit unavailable/read-only state rather than synthetic zeroes or fake write actions, and credential secrets are never displayed or logged

### Requirement: Standalone nsh 0.8.0 preview package builds offline outside CLI workspace
The Phase 0 `apps/alan-gui/` Rust package SHALL build and verify offline against pinned `nsh 0.8.0` macOS crates without adding GUI dependencies to Alan's root `Cargo.toml`, `Cargo.lock`, or `crates/`.

#### Scenario: Offline checks pass cleanly on macOS without root workspace changes
- **WHEN** a developer runs `cargo check --offline --locked`, `cargo test --offline --locked`, and `CARGO_NET_OFFLINE=true nsh check` inside `apps/alan-gui/`
- **THEN** all checks succeed without QuickJS or network access while Alan's root workspace files and architecture/source-size gates remain unaffected
