# Spec Delta

## Purpose

Defines the refined Alan9 personal computing workbench UX contract for `Alan.app`, covering Root-First zero-Wake lazy boot, the dual-orientation (`Top | Side`) 1U Project Rack and iOS 6 split-drawer recessed bay across `Field` and `Swiss` editions, mechanism-first `Isolated (CoW)` delivery without manual `Apply Back`, and keyboard-first Composer and Mount Chip controls.

## ADDED Requirements

### Requirement: Workbench projects over aP with Root-First zero-Wake lifecycle
`Alan.app` SHALL project runtime state solely through `AgentActorView::Client` without a private database, embedded PTY, or background daemon, replacing `sleeping` and `Wake` with unified `idle` state, direct Root Stage landing, lazy-boot on first submission, dynamic `tty` discovery, and an ephemeral Scratchpad module.

#### Scenario: Selecting an unselected idle project blade opens Root stage immediately
- **WHEN** a user clicks an unselected project blade in the Project Rack (`Top` or `Side`) whose host is unlaunched or idle
- **THEN** `Alan.app` displays the project status as `idle` with no `sleeping` label or `Wake` button
- **AND** Stage switches straight to that project's `Root` showing the last rollout or handoff brief, unread Cron Inbox summary, and a focused Composer ready for input while keeping the recessed bay closed (unless `Pin` is enabled)

#### Scenario: First prompt submission lazy-boots an unlaunched project
- **WHEN** a user submits a prompt or command to an unlaunched `idle` project
- **THEN** `Alan.app` transitions the project blade from `idle` through `starting...` to `running`, launches `alan host serve` for that project, and delivers the queued input once `/agent/root` is ready

#### Scenario: Externally owned terminal instances appear dynamically with discreet tty badge
- **WHEN** externally owned `alan` terminal instances are discovered versus when none exist
- **THEN** discovered external `tty` instances appear dynamically in the Project Rack with a discreet `tty` indicator without claiming host ownership on quit
- **AND** when no external `tty` instances are discovered, the Rack leaves zero empty `tty` footprint

#### Scenario: Ephemeral Scratchpad and bind module sit at the end of the Project Rack
- **WHEN** the user views the trailing end of the Project Rack (`Top` right end or `Side` bottom end)
- **THEN** `Scratchpad (--ephemeral)` and the `+` project bind module are accessible there
- **AND** activating `Scratchpad (--ephemeral)` opens an ephemeral Root session isolated from persistent project Ledgers

### Requirement: Dual-orientation Project Rack, Split-Drawer Recessed Bay, and single-source layout enforce zero cross-pane redundancy
`Alan.app` SHALL organize the workbench around a dual-orientation 1U Project Rack (`RackLayout::Top` default Form 3 and `RackLayout::Side` Form 4) with an iOS 6 split-drawer recessed bay (`BAY`), a full-width Stage, and a default-collapsed 2-tab Right Inspector—preserving zero cross-pane redundancy and isomorphic structure across `Field` and `Swiss` editions in Light and Dark modes.

#### Scenario: Dual interchangeable Rack orientations switch live and via CLI
- **WHEN** the user runs `Alan.app` in default `Top` mode (`RackLayout::Top`) versus switching to `Side` mode (`RackLayout::Side`) via topbar `Top | Side`, `⌘K`, or `--rack top|side`
- **THEN** `Top` renders a full-width horizontal 1U Eurorack chassis strip across the top (`~175px` minimum blade width with horizontal scroll beyond 5–6 projects), freeing the full left side for Stage, and splits downward via an upward machined pointer notch (`▲`) into a full-width recessed bay
- **AND** `Side` renders a fixed vertical 1U Project Rack on the left whose project slots never jump vertically, pulling out a full-height vertical recessed chassis bay (`BAY`) to the right via a leftward machined pointer notch (`◀`) with vertical scroll for 10–20 Workstreams (floating or auto-closing on narrow `<1100px` viewports unless `Pin` is enabled)

#### Scenario: Open and close trigger cadence governs blades, latch pills, and bay cartridges
- **WHEN** the user interacts with the active project blade, `N WS ▾` latch pill, Stage Header bay trigger (`Bay · N WS (⌘E)`), `⌘E`, or bay cartridges
- **THEN** re-clicking the active project blade, clicking its `N WS ▾` latch pill, clicking the Stage Header bay trigger, or pressing `⌘E` splits open the recessed bay
- **AND** clicking any cartridge inside the bay (`Root`, Workstream, or live child Process) activates it on Stage and auto-closes the bay unless `Pin` is enabled inside the bay

#### Scenario: Split-drawer recessed bay is the single authoritative home for Workstreams and Processes
- **WHEN** the user inspects or creates Workstreams and child Agent Processes
- **THEN** the duplicate Stage Header collapsible Workstreams strip is absent, leaving Stage Header with only the clickable focus breadcrumb (`project / Root ▸ #42 · CoW` returning to Root in one click), optional `tty` badge, quiet `Bay · N WS (⌘E)` trigger, and `Chat | Tape` (`⌘T`) switcher
- **AND** the split-drawer recessed bay serves as the single authoritative home for `Root`, Workstreams, live child Processes (with deterministic geometric or pixel-beacon avatars and zero human personas or `@mention` chat affordances), `Pin` toggle, and an inline `+ New Workstream` creation bar at the bay bottom that inserts a new Workstream cartridge immediately without modal dialogs
- **AND** `Top` bay arranges cartridges in a multi-row grid (`~220px` cards, 4–5 per row, max `~230px` height with vertical scroll inside the bay), while `Side` bay stacks them vertically full-height

#### Scenario: Topbar controls stay discreet while Right Inspector defaults collapsed with two X-Ray tabs
- **WHEN** `Alan.app` renders the topbar and attaches to a project
- **THEN** the topbar right holds discreet `⌘K`, `Mounts · N`, `Files`, `Top | Side`, `Field | Swiss`, `Light | Dark`, and `⚙` (`Settings ⌘,`) controls, while `Sound` configuration remains in `Settings > General & Sound` and `⌘K`
- **AND** the Right Inspector starts collapsed, toggles via `⌘\` or topbar `Mounts · N` / `Files` capsules (pinnable on wide viewports), and exposes only `Mounts & Inbox` and `Files` (with `Mount in Finder`), omitting any redundant `/proc` tab

#### Scenario: Isomorphic Field and Swiss editions express distinct material craft
- **WHEN** the user switches between `Field` (`Field Silver` / `Field Black`) and `Swiss` (`Light` / `Dark`) editions
- **THEN** `Field` renders CNC anodized 1U blades, a top specular chamfer, subtle rail CNC fastener marks, a dark micro-perforated backplate with inner top shadow, a machined `▲`/`◀` pointer notch, and recessed optical micro-LEDs (`idle`, `running`, orange `yield`)
- **AND** `Swiss` maintains 100% isomorphic split-drawer structure, layout hierarchy, keyboard shortcuts, telemetry fields, and `▲`/`◀` notch using crisp matte architectural planes, 1px hairlines, and Klein Blue / high-contrast accents without screws or perforation dots

### Requirement: Global Needs You Yield bar separates blocking decisions from Inbox
`Alan.app` SHALL render a global `36px` blocking `Needs You` Yield bar above Stage (below the Top Rack/Bay in `Top` layout and below the Topbar in `Side` layout) for cross-project human approvals and escalations, keeping non-blocking Cron Inbox digests out of the blocking bar.

#### Scenario: Yield bar cycles across projects and supports inline triage
- **WHEN** one or more attached projects have pending human approval or Yield requests
- **THEN** the `36px` Yield bar shows `[1/N]` cycling controls (`⌘J`), inline `Approve` and `Deny` actions, expandable inline `Inspect`, and `Jump ↗` to focus the requesting project and Process

#### Scenario: Cron Inbox digests remain non-blocking on the Project Rack
- **WHEN** an autonomous Cron run produces an informational digest without requiring human intervention
- **THEN** the digest increments the quiet unread indicator on the Project Rack blade and surfaces in Root Inbox summary and `Mounts & Inbox` without triggering the blocking `Needs You` bar

### Requirement: Stage presents Chat, Tape checkpoints, Changes diff, and Handoff Receipts
Center Stage SHALL render clean `Chat` narrative with collapsed read-only `Action Summary` disclosures, Inline Live Process Receipt Cards, structured Handoff Receipt Cards, per-Checkpoint `Tape` rollback without a `Graph` view (Checkpoint Fork deferred pending runtime support), full-width `Changes` (`⌘D`), and exact external handoff.

#### Scenario: Chat displays clean narrative, collapsed Action Summary, and live Process Receipts
- **WHEN** Root delegates work to child Agent Processes during a turn
- **THEN** `Chat` renders clean narrative with read-only `Action Summary` blocks collapsed by default and Inline Live Process Receipt Cards that dive directly into `/agent/<pid>` on click

#### Scenario: Structured Handoff Receipt surfaces verdict, proofs, telemetry, and discreet actions
- **WHEN** Root or a Workstream completes a task
- **THEN** Stage renders a Handoff Receipt Card containing a 1-line verdict, honest Proof Chips derived from observed checks, a topology-agnostic Delivery Anchor, a tabular Machine Telemetry strip (elapsed, tokens, cache, cost, turns, tools, isolation backing, and expandable commands), and quiet `Diff`, `Rollback`, and `Open ↗` actions

#### Scenario: Tape Checkpoints support click-to-rollback without a Graph view
- **WHEN** the user switches to `Tape` (`⌘T`)
- **THEN** each Checkpoint offers click-to-rollback actions targeting that checkpoint turn, Checkpoint Fork remains deferred pending runtime `machine/ctl` fork support, and no separate `Graph` mode is presented

#### Scenario: Diff switches Stage to full-width Changes view and Esc returns
- **WHEN** the user triggers `Diff` or presses `⌘D`
- **THEN** Stage switches to a full-width `Changes` diff view, and pressing `Esc` returns cleanly to `Chat`

#### Scenario: Discreet external handoff targets the exact Agent Process
- **WHEN** the user invokes `Terminal ↗` or `Editor / Finder ↗`
- **THEN** `Terminal ↗` targets `alan attach` at the active `/agent/root` or `/agent/<pid>` endpoint and `Editor / Finder ↗` opens the focused workspace without embedding a PTY or code editor

### Requirement: Mechanism-first isolation uses CoW semantics without manual Apply Back
`Alan.app` SHALL name isolation modes `Read-Only`, `Shared`, and `Isolated (CoW)`, backing Tier-3 with OS copy-on-write before deterministic `git worktree` fallback, removing manual `Apply Back`, attempting autonomous recovery first, and adapting delivery to local or remote repository topology.

#### Scenario: Isolation selector presents mechanism-first labels and CoW fallback
- **WHEN** a user creates or configures a Workstream isolation tier
- **THEN** the UI offers `Read-Only`, `Shared`, and `Isolated (CoW)` without labeling Tier-3 as `Worktree`
- **AND** `Isolated (CoW)` uses APFS `clonefile(2)` on macOS or `FICLONE` on Linux, falling back deterministically to `git worktree` only when filesystem CoW is unavailable, while reporting the actual backing in Machine Telemetry

#### Scenario: Single-writer and clean parallel CoW outcomes persist without Apply Back
- **WHEN** a single-writer or personal-note task completes, or parallel `Isolated (CoW)` subagents merge cleanly on a 3-way match
- **THEN** changes persist or auto-sync directly (protected by `Tape` Checkpoints) with no manual `Apply Back` button presented to the user

#### Scenario: Agent attempts autonomous recovery before escalating conflicts to Needs You
- **WHEN** verification fails or parallel `Isolated (CoW)` changes produce a merge conflict
- **THEN** the Agent attempts best-effort autonomous repair and re-verification within policy and retry bounds before escalating to the `Needs You` Yield bar

#### Scenario: Delivery adapts to local-only versus remote-configured repository topologies
- **WHEN** verified work is delivered in a local Git repository without remotes versus a repository with configured remotes
- **THEN** local-only repositories merge cleanly into the target branch locally, while remote-configured repositories follow the repository's configured remote, PR, or review mechanism without hardcoding GitHub or Codex

### Requirement: Keyboard-first Composer and zero-confirmation Mount Chips govern input and mounts
The Composer SHALL distinguish Idle and Running keyboard semantics (`Enter`, `!` `CMD` badge, `@`, `/`, `⌘Enter`/`Steer`, `Stop (Esc)`) and create `RO`-default, toggleable Mount Chips directly from `⌘⇧M` (`mod+shift+m`), `/mount`, or folder drag-and-drop without secondary confirmation dialogs.

#### Scenario: Idle Composer supports Enter, CMD badge, file mentions, and slash commands
- **WHEN** the focused Agent Process is idle and the user interacts with the Composer
- **THEN** `Enter` submits the prompt, typing `!` activates a visible `CMD` badge for governed command execution, `@` opens project file/context completion, and `/` opens slash command completion

#### Scenario: Running Composer separates queuing, mid-flight steering, and Stop
- **WHEN** the focused Agent Process is actively running
- **THEN** `Enter` queues the next prompt, `⌘Enter` or `Steer` injects mid-flight steering, and a tactile `Stop (Esc)` control cancels the active turn

#### Scenario: Fuzzy mount picker and drag-and-drop create toggleable Mount Chips without confirmation
- **WHEN** the user selects a directory via `⌘⇧M` or `/mount` fuzzy picker, or drags a folder onto the Composer
- **THEN** a Mount Chip appears immediately above the input with `RO` selected by default and zero second confirmation modal
- **AND** clicking the chip or pressing `Tab` toggles its access mode between `RO` and `RW` prior to Host Mount Service grant issuance
