## RENAMED Requirements
- FROM: `### Requirement: Inspector and Namespace have distinct owners`
- TO: `### Requirement: Inspector and Files have distinct owners`

## MODIFIED Requirements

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
