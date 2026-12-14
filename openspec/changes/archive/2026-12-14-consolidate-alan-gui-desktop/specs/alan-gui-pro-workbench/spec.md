## MODIFIED Requirements

### Requirement: Status is shown once with one vocabulary
`Alan.app` SHALL map runtime state to exactly one status vocabulary (`idle`, `starting`,
`running`, `needs you`, `disconnected`, `error`, `exited`, `unavailable`, `unknown`) on every surface, SHALL show the focused
project's name once per screen, and SHALL render a Handoff Receipt only after user-initiated work
in that session.

#### Scenario: Topbar and sidebar agree
- **WHEN** a focused session is idle after the sidebar has been removed
- **THEN** the topbar and the matching Quick Open result both read `idle`
- **AND** no surface reads `Ready`

#### Scenario: A child needs input while Root is idle
- **WHEN** a live child has a pending request and its parent is idle
- **THEN** the child receipt and Quick Open show `needs you` and the Root row remains `idle`
- **AND** a missing or stale Machine observation cannot establish idle or running from Process lifetime

#### Scenario: Untouched session shows no Handoff Receipt
- **WHEN** a session has completed boot-time work but the user has not sent a message
- **THEN** Stage shows the empty project state without a Handoff Receipt

### Requirement: Agent control surface matches the presentation
`Alan.app` SHALL expose desktop controls, report status at `alan.topbar.status`, accept
`system`, `light` and `dark` for `alan.settings.theme`, and preserve confirmation
and Channel B restrictions.

#### Scenario: Retired controls are absent and guarded controls still require confirmation
- **WHEN** an `nsh-agent/0.3` caller snapshots Channel A
- **THEN** the sidebar and Activity disclosures, `alan.rack.layout`, `alan.rack.bay_pinned`, `alan.settings.style`, `alan.settings.sound`, `alan.viewport.rack_layout`, `alan.viewport.bay_pinned`, `alan.stage.home`, `alan.home.activity_table`, `alan.viewport.bay_open` and `alan.inspector.fs_path` are absent
- **AND** `alan.yield.*`, `alan.stage.rollback`, `alan.composer.submit`, `alan.mount.*`,
  `alan.settings.posture` and `alan.settings.mcp` still require a two-phase `confirmToken`

### Requirement: Work discovery is independent of layout
Quick Open SHALL find authorized working targets regardless of tile visibility. The Dock SHALL map windows only.

#### Scenario: Multiple background tasks start
- **WHEN** Root launches children while the user is editing
- **THEN** inline receipts and Quick Open can reveal each child without stealing focus, multiplying windows or requiring Namespace
- **AND** a passive digest cannot replace or dismiss a mandatory decision

#### Scenario: Navigate with no sidebar or Activity page
- **WHEN** the user searches from a blank desktop or an open Agent
- **THEN** Quick Open offers projects, attached sessions, explicit attachment, Agent focus, work creation, Quick Chat and Settings without a second project selector
- **AND** the system bar keeps activity counts, decision access and shutdown accounting independent of tile visibility

## ADDED Requirements

### Requirement: Inspector and Namespace have distinct owners
The Inspector SHALL offer only Context and Usage. Namespace SHALL own file
browsing, file previews and session history. Explicit Finder mounts SHALL
remain separate, confirmation-gated commands.

#### Scenario: Inspect files from a focused Agent
- **WHEN** the user opens Namespace from Quick Open
- **THEN** the page uses the selected boot and path without a second inspector browser or background file selection
- **AND** browsing does not mount anything in Finder

#### Scenario: Inspect cost and context
- **WHEN** the user opens Inspector
- **THEN** `alan.inspector.tab` accepts `context` and `usage` and rejects `files`
- **AND** token counts, cost, context usage, budget and connections remain available with each figure listed once

## REMOVED Requirements

### Requirement: Optional navigation complements the spatial Dock
**Reason**: Duplicate project selection can disagree with desktop focus.
**Migration**: Use Quick Open for projects, Agents, terminal attachment and named work.

### Requirement: Activity home gives a cross-project overview
**Reason**: A second overview duplicates live status and decision tracking.
**Migration**: Use the system bar, Quick Open, Inspector Usage and Dock.

### Requirement: Inspector separates context, usage and files
**Reason**: Separate Files and Namespace browsers retain incompatible selections.
**Migration**: Open Namespace for files and history. Use Context or Usage for inspection.
