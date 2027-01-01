## MODIFIED Requirements

### Requirement: Agent control surface matches the presentation
`Alan.app` SHALL expose desktop controls matching the Machine Switcher, centered `Alan` Dynamic Island, Agents Monitor Tile, contextual `Files` preview actions, and confirmation-gated `alan.quartermaster.*` and `alan.memory.*` Channel A controls, report status at `alan.topbar.status`, accept `system`, `light` and `dark` for `alan.settings.theme`, and preserve `alan.yield.*` bindings, confirmation gates, and Channel B restrictions.

#### Scenario: Retired controls are absent and guarded controls still require confirmation
- **WHEN** an `nsh-agent/0.3` caller snapshots Channel A
- **THEN** the sidebar and Activity disclosures, `alan.rack.layout`, `alan.rack.bay_pinned`, `alan.settings.style`, `alan.settings.sound`, `alan.viewport.rack_layout`, `alan.viewport.bay_pinned`, `alan.stage.home`, `alan.home.activity_table`, `alan.viewport.bay_open`, `alan.inspector.fs_path`, `alan.settings.mcp`, `alan.settings.skills`, and `alan.settings.memory` are absent
- **AND** `alan.yield.*` controls remain bound through the Agents Monitor Tile
- **AND** `alan.yield.*`, `alan.stage.rollback`, `alan.composer.submit`, `alan.mount.*`, `alan.settings.posture`, and mutating `alan.quartermaster.*` controls require a two-phase `confirmToken`

### Requirement: Work discovery is independent of layout
A typed Quick Open search SHALL find authorized working targets—including `Quartermaster` (`/mnt/package`) and `Memory` (`/mnt/mem`)—regardless of tile visibility or the active Machine Switcher filter. The Dock SHALL map only the windows visible in the active machine scope, while the centered global Dynamic Island SHALL keep activity counts, decision access, and shutdown accounting independent of both tile visibility and machine scope filtering.

#### Scenario: Follow work across process lifetimes
- **WHEN** Monitor shows a machine
- **THEN** each observed live execution appears once with status, available project context and independent delegation and Workstream relationships
- **AND** decisions on other machines remain reachable and bound to their original request
- **AND** saved work remains discoverable through Quick Open and Tape where the catalog is available, without counting an exited process or checkpoint as a live Agent
- **AND** Focus targets an observed owner, Resume rechecks eligibility, archived work is inspectable and Fork remains tied to a supported recorded point

#### Scenario: Multiple background tasks start
- **WHEN** Root launches children while the user is editing
- **THEN** inline receipts and Quick Open can reveal each child without stealing focus, multiplying windows or requiring `Files`
- **AND** a passive digest cannot replace or dismiss a mandatory decision

#### Scenario: Navigate with no sidebar or Activity page
- **WHEN** the user searches from a blank desktop, a filtered machine scope, or an open Agent
- **THEN** Quick Open offers projects, attached sessions, explicit attachment, Agent focus, work creation, new chat with or without a project, `Quartermaster`, `Memory`, `Files`, `Agents Monitor`, and `Settings` without a second project selector
- **AND** selecting a target hidden by the active machine filter widens or switches scope to reveal it
- **AND** the centered Dynamic Island keeps global activity counts, decision access and shutdown accounting independent of tile visibility and machine filtering

### Requirement: Inspector and Files have distinct owners
The Inspector SHALL offer only Context and Usage. The `Files` tile (`⌘⇧B`, with `Files | History` tabs) SHALL own file browsing, file previews, contextual `Ask Alan` line-selection referencing, and session history. The connected client tree at `/`, Agent files at `/agent/<pid>`, Host grant records and the Process mount table SHALL remain distinct. Explicit Finder mounts SHALL remain separate, confirmation-gated commands.

#### Scenario: Inspect files from a focused Agent
- **WHEN** the user opens `Files` from Quick Open, the Alan menu, or `⌘⇧B`
- **THEN** the page uses the selected boot and path without a second inspector browser or background file selection
- **AND** selecting lines in file preview reveals a floating contextual `Ask Alan` pill beside the selection (with a destination chevron and a footer fallback when scrolled out of view) rather than adding a button to the global System Bar
- **AND** browsing does not mount anything in Finder

#### Scenario: Inspect a process from Context or Monitor
- **WHEN** Resources is opened for an observed live Agent
- **THEN** Files reads `/proc/<pid>/namespace` on that boot, labels the execution machine, shows reported mount paths and modes and allows viewing raw text
- **AND** absent, partial or unverifiable origin, capability and lease evidence cannot be inferred from client visibility, Host grants or a mount path
- **AND** opening Resources never grants, mounts or exports anything

#### Scenario: Inspect cost and context
- **WHEN** the user opens Inspector
- **THEN** `alan.inspector.tab` accepts `context` and `usage` and rejects `files`
- **AND** token counts, cost, context usage, budget and connections remain available with each figure listed once
