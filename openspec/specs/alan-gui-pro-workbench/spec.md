# alan-gui-pro-workbench Specification

## Purpose

Defines the professional workbench presentation contract for `Alan.app`: a single design system
that follows macOS appearance, one source-list navigator, a cross-project Activity home, honest
deduplicated status, a structured Inspector, a Composer that carries usage and posture, and the
matching agent control surface.

## Requirements

### Requirement: Single design system follows macOS appearance without decorative hardware
`Alan.app` SHALL render one design system with a fixed token set (five-step type scale, 4px
spacing grid, two corner radii, one accent color and fixed status colors), SHALL reserve
monospace for machine data, SHALL offer `System`, `Light` and `Dark` appearance with `System` as
the default, and SHALL NOT render simulated hardware, material textures, synthesized UI sounds or
haptics.

#### Scenario: System appearance follows macOS live
- **WHEN** the appearance preference is `System` and macOS switches between light and dark
- **THEN** `Alan.app` re-renders in the matching appearance without restart
- **AND** choosing `Light` or `Dark` in `Settings › General`, the command palette or `⌘⇧L`
  forces that appearance and persists it

#### Scenario: Chrome uses proportional type and data uses monospace
- **WHEN** any screen renders buttons, navigation, labels or prose
- **THEN** they use the proportional UI face from the type scale
- **AND** paths, PIDs, token counts, costs, durations, commands and diffs use tabular monospace

#### Scenario: No decorative hardware or sound
- **WHEN** the user interacts with any control or views any screen
- **THEN** no rotary knob, fader meter, OLED readout, rack screw, LED bezel, machined notch,
  speaker grille, finish swatch or texture background is drawn
- **AND** no click sound or haptic is emitted, while continuity motion honors macOS Reduce Motion

### Requirement: Optional navigation complements the spatial Dock
`Alan.app` SHALL present projects, external terminal sessions and Quick Chat in an optional
collapsible navigator, SHALL expand the active project inline into `Root`, Workstreams, live
child Processes and an advanced `New workstream` action, and SHALL NOT offer alternative rack orientations,
a recessed bay or a pin control.

#### Scenario: Selecting a project lands on Root and reveals its agents inline
- **WHEN** the user selects a project row
- **THEN** Stage shows that project's Root with a focused Composer
- **AND** the row expands to list `Root`, non-archived Workstreams with isolation tags, live child
  Processes with `#pid`, and named work creation, each reachable from Quick Open

#### Scenario: Sidebar sections appear only when populated
- **WHEN** no external terminal instances are discovered
- **THEN** the `Terminal sessions` section is absent
- **AND** when instances are discovered they appear there with their status and are selectable

### Requirement: Activity home gives a cross-project overview
When Activity is requested, `Alan.app` SHALL show an Activity overview listing every
bound project and attached session with status, current activity, needs-you count and, for
attached sessions, session tokens and cost, and SHALL NOT place illustrations on the canvas.

#### Scenario: Activity rows reflect live aP state
- **WHEN** projects are bound and some have attached sessions
- **THEN** each row shows the shared status word, latest activity text, pending decision count and
  session usage derived from that session's aP projection
- **AND** activating a row focuses that project or session

#### Scenario: First run shows concise onboarding
- **WHEN** no projects are bound and no sessions are attached
- **THEN** the home shows one short explanation with `Open Project…` and `Quick Chat` actions

### Requirement: Status is shown once with one vocabulary
`Alan.app` SHALL map runtime state to exactly one status vocabulary (`idle`, `starting`,
`running`, `needs you`, `disconnected`, `error`, `exited`, `unavailable`, `unknown`) on every surface, SHALL show the focused
project's name once per screen, and SHALL render a Handoff Receipt only after user-initiated work
in that session.

#### Scenario: Topbar and sidebar agree
- **WHEN** a focused session is idle
- **THEN** the topbar status chip, the sidebar row and the Activity row all read `idle`
- **AND** no surface reads `Ready`

#### Scenario: A child needs input while Root is idle
- **WHEN** a live child has a pending request and its parent is idle
- **THEN** the child receipt and Quick Open show `needs you` and the Root row remains `idle`
- **AND** a missing or stale Machine observation cannot establish idle or running from Process lifetime

#### Scenario: Untouched session shows no Handoff Receipt
- **WHEN** a session has completed boot-time work but the user has not sent a message
- **THEN** Stage shows the empty project state without a Handoff Receipt

### Requirement: Inspector separates context, usage and files
`Alan.app` SHALL provide a collapsed-by-default Inspector with `Context`, `Usage` and `Files`
tabs, SHALL render each budget figure once as tabular text, and SHALL expose the tabs through
`alan.inspector.tab` values `context`, `usage` and `files`.

#### Scenario: Usage tab reports session economics
- **WHEN** the focused session reports usage and budget snapshots
- **THEN** `Usage` lists input, cached, output and reasoning tokens, session cost, context window
  utilization and each budget limit once, followed by the session's LLM connections

### Requirement: Composer carries posture, mounts and live usage
`Alan.app` SHALL show staged Mount Chips only when present, SHALL expose mount, trust posture and
keyboard hints in a compact Composer footer with a live context / token / cost readout, and SHALL
allow posture changes only for sessions that have not started.

#### Scenario: Posture is editable before start and read-only after
- **WHEN** the focused project has no running session
- **THEN** the posture menu changes the posture used by the next lazy boot
- **AND** when a session is running the posture is shown read-only with an explanation

### Requirement: Agent control surface matches the presentation
`Alan.app` SHALL remove agent controls for retired surfaces (`alan.rack.layout`,
`alan.rack.bay_pinned`, `alan.settings.style`, `alan.settings.sound`,
`alan.viewport.rack_layout`, `alan.viewport.bay_pinned`), SHALL publish the topbar status as
`alan.topbar.status`, SHALL expose the Activity home as `alan.stage.home`, SHALL accept
`system`, `light` and `dark` for `alan.settings.theme`, and SHALL keep all
confirm-gated and Channel B allowlist guarantees unchanged.

#### Scenario: Retired controls are absent and guarded controls still require confirmation
- **WHEN** an `nsh-agent/0.3` caller snapshots Channel A
- **THEN** none of the retired control ids appear
- **AND** `alan.yield.*`, `alan.stage.rollback`, `alan.composer.submit`, `alan.mount.*`,
  `alan.settings.posture` and `alan.settings.mcp` still require a two-phase `confirmToken`

### Requirement: Work discovery is independent of layout
Quick Open SHALL find authorized working targets regardless of tile visibility. The Dock SHALL map windows only.

#### Scenario: Multiple background tasks start
- **WHEN** Root launches children while the user is editing
- **THEN** inline receipts and Quick Open can reveal each child without stealing focus, multiplying windows or requiring Namespace
- **AND** a passive digest cannot replace or dismiss a mandatory decision
