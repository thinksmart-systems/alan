# alan-gui-pro-workbench Specification

## Purpose

The Dock and Quick Open navigate the continuous desktop. Files owns
file browsing and history. The workbench follows macOS appearance and
shares status, Context, Usage and Composer actions with accessible controls.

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

### Requirement: Status is shown once with one vocabulary
`Alan.app` SHALL map runtime state to exactly one status vocabulary (`idle`, `starting`,
`running`, `needs you`, `disconnected`, `error`, `exited`, `unavailable`, `unknown`) on every surface, SHALL show the focused
project's name once per screen, and SHALL render a Handoff Receipt only after user-initiated work
in that session.

#### Scenario: Topbar and Quick Open agree
- **WHEN** a focused session is idle
- **THEN** the topbar and the matching Quick Open result both read `idle`
- **AND** no surface reads `Ready`

#### Scenario: A child needs input while Root is idle
- **WHEN** a live child has a pending request and its parent is idle
- **THEN** the child receipt and Quick Open show `needs you` and the Root row remains `idle`
- **AND** a missing or stale Machine observation cannot establish idle or running from Process lifetime

#### Scenario: Untouched session shows no Handoff Receipt
- **WHEN** a session has completed boot-time work but the user has not sent a message
- **THEN** Stage shows the empty project state without a Handoff Receipt

### Requirement: Composer carries posture, mounts and live usage
`Alan.app` SHALL show staged Mount Chips only when present, SHALL expose mount, trust posture and
keyboard hints in a compact Composer footer with a live context / token / cost readout, and SHALL
allow posture changes only for sessions that have not started.

#### Scenario: Posture is editable before start and read-only after
- **WHEN** the focused project has no running session
- **THEN** the posture menu changes the posture used by the next lazy boot
- **AND** when a session is running the posture is shown read-only with an explanation

### Requirement: Agent control surface matches the presentation
`Alan.app` SHALL expose desktop controls matching the Namespace Switcher, centered `Alan` Dynamic Island, unified anchored Island Drawer, and contextual `Files` preview actions, report status at `alan.topbar.status`, accept `system`, `light` and `dark` for `alan.settings.theme`, and preserve `alan.yield.*` bindings, confirmation gates, and Channel B restrictions.

#### Scenario: Retired controls are absent and guarded controls still require confirmation
- **WHEN** an `nsh-agent/0.3` caller snapshots Channel A
- **THEN** the sidebar and Activity disclosures, `alan.rack.layout`, `alan.rack.bay_pinned`, `alan.settings.style`, `alan.settings.sound`, `alan.viewport.rack_layout`, `alan.viewport.bay_pinned`, `alan.stage.home`, `alan.home.activity_table`, `alan.viewport.bay_open` and `alan.inspector.fs_path` are absent
- **AND** `alan.yield.*` controls remain bound through the unified anchored Island Drawer without requiring the retired top-left notification card
- **AND** `alan.yield.*`, `alan.stage.rollback`, `alan.composer.submit`, `alan.mount.*`, `alan.settings.posture` and `alan.settings.mcp` still require a two-phase `confirmToken`

### Requirement: Work discovery is independent of layout
Quick Open SHALL find authorized working targets regardless of tile visibility or the active Namespace Switcher filter. The Dock SHALL map only the windows visible in the active Namespace scope, while the centered global Dynamic Island SHALL keep activity counts, decision access, and shutdown accounting independent of both tile visibility and Namespace scope filtering.

#### Scenario: Multiple background tasks start
- **WHEN** Root launches children while the user is editing
- **THEN** inline receipts and Quick Open can reveal each child without stealing focus, multiplying windows or requiring `Files`
- **AND** a passive digest cannot replace or dismiss a mandatory decision

#### Scenario: Navigate with no sidebar or Activity page
- **WHEN** the user searches from a blank desktop, a filtered Namespace scope, or an open Agent
- **THEN** Quick Open offers projects, attached sessions, explicit attachment, Agent focus, work creation, new chat with or without a project and Settings without a second project selector
- **AND** selecting a target hidden by the active Namespace filter widens or switches scope to reveal it
- **AND** the centered Dynamic Island keeps global activity counts, decision access and shutdown accounting independent of tile visibility and Namespace filtering

### Requirement: Inspector and Files have distinct owners
The Inspector SHALL offer only Context and Usage. The `Files` tile (`⌘⇧B`, with `Files | History` tabs) SHALL own file browsing, file previews, contextual `Ask Alan` line-selection referencing, and session history, reserving `Namespace` for the top-left scope switcher. Explicit Finder mounts SHALL remain separate, confirmation-gated commands.

#### Scenario: Inspect files from a focused Agent
- **WHEN** the user opens `Files` from Quick Open, the Alan menu, or `⌘⇧B`
- **THEN** the page uses the selected boot and path without a second inspector browser or background file selection
- **AND** selecting lines in file preview reveals a floating contextual `Ask Alan` pill beside the selection (with a destination chevron and a footer fallback when scrolled out of view) rather than adding a button to the global System Bar
- **AND** browsing does not mount anything in Finder

#### Scenario: Inspect cost and context
- **WHEN** the user opens Inspector
- **THEN** `alan.inspector.tab` accepts `context` and `usage` and rejects `files`
- **AND** token counts, cost, context usage, budget and connections remain available with each figure listed once

### Requirement: Choose a model by task
Settings SHALL show the effective configured target for each named role alongside its account or pool and describe when changes apply.

#### Scenario: Find a decision model
- **WHEN** a user searches Quick Open for Jev, decision model, deliberation, System 1 or System 2
- **THEN** they can reach the accounts and models page and see New chats, System 1 and System 2 with help explaining each numbered role

#### Scenario: Connect Jev
- **WHEN** the user enters a TypeSafe Jev API key
- **THEN** send it to the CLI credential owner through stdin, never in arguments, and leave all roles unchanged
- **AND** offer Jev for decisions only and distinguish a saved credential from a verified inference

#### Scenario: Change one binding
- **WHEN** the user explicitly saves a target
- **THEN** confirm the selected role by reading its saved binding and preserve the other roles and running conversations

#### Scenario: Find the account in use
- **WHEN** the user checks which account a role uses
- **THEN** show direct assignments on saved accounts and separate adding an account from changing a model
- **AND** show configured pools when choosing a target without dumping CLI records on the settings page

### Requirement: Choose a model or pool in context
Intelligence SHALL separate account setup, pool management and role bindings. The composer and roles SHALL use one searchable chooser presenting model and account together, filtering decision-only targets by role.

#### Scenario: Change one conversation
- **WHEN** a user picks a model or pool in a conversation and sends a generation request
- **THEN** the desktop carries that choice with the input, including the first message of a draft
- **AND** the Process captures the authorized callable at admission without changing saved roles, active work or other conversations

#### Scenario: Unavailable target
- **WHEN** an explicit target is unavailable or withheld
- **THEN** reject the input without silently using a different model

#### Scenario: Manage a shared pool
- **WHEN** a user creates or edits a pool
- **THEN** expose ordered candidates, strategy, explicit cross-model permission and an illustrative fallback preview without inference
- **AND** verify changes through Connection Service and prevent deletion of a bound pool
