## ADDED Requirements

### Requirement: Quartermaster and Memory run as first-class Desktop Tiles while Settings omits Extensions
`Alan.app` SHALL expose `Quartermaster` (`/mnt/package`) and `Memory`
(`/mnt/mem`) as first-class Desktop Tiles peer to `Namespace` and `Agents
Monitor`, SHALL remove `Settings → EXTENSIONS`, and SHALL place renamed
`External Clients` under `Settings → System`. `Quartermaster` SHALL provide
unified facet filtering, manual inspection, adjacent `Namespace` mount jumps,
explicit grant and Host secret controls, and unified package import.

#### Scenario: User inspects a package manual and jumps to its live mount in Namespace
- **WHEN** the user opens `Quartermaster` from Quick Open or the app menu,
  selects an active fileserver or `mcp2fs` package, views its `/man` manual,
  and clicks its `/mnt/<id>` mount link
- **THEN** `Quartermaster` renders the manual directly from
  `/mnt/package/installed/<pkg>/man/...`
- **AND** clicking `/mnt/<id>` opens or focuses an adjacent `Namespace` tile
  browsing that live mounted tree

#### Scenario: User configures grants and Host Store secrets from Quartermaster
- **WHEN** the user transitions a package from `Manuals` to `Active` with
  `ReadWrite` access and enters a declared `required_secrets` value in
  `Quartermaster`
- **THEN** the binding commits through `/mnt/package/installed/<pkg>/ctl`
- **AND** the secret passes only to the Host credential adapter via stdin
  without appearing in CLI arguments, `/mnt/package`, or agent Tape

#### Scenario: Settings contains no Extensions group and Memory opens as its own tile
- **WHEN** the user opens `Settings`
- **THEN** no `EXTENSIONS` heading, `MCP Servers`, `Skills & Packages`, or
  `Memory` tab is present
- **AND** `External Clients` appears under `System`, while opening `Memory`
  from Quick Open or the app menu opens the standalone `/mnt/mem` Desktop Tile

## MODIFIED Requirements

### Requirement: Agent control surface matches the presentation
`Alan.app` SHALL expose desktop controls, report status at `alan.topbar.status`,
accept `system`, `light` and `dark` for `alan.settings.theme`, expose
confirmation-gated `alan.quartermaster.*` and `alan.memory.*` Channel A
controls, and preserve confirmation and Channel B restrictions.

#### Scenario: Retired controls are absent and guarded controls still require confirmation
- **WHEN** an `nsh-agent/0.3` caller snapshots Channel A
- **THEN** the sidebar and Activity disclosures, `alan.rack.layout`,
  `alan.rack.bay_pinned`, `alan.settings.style`, `alan.settings.sound`,
  `alan.viewport.rack_layout`, `alan.viewport.bay_pinned`, `alan.stage.home`,
  `alan.home.activity_table`, `alan.viewport.bay_open`,
  `alan.inspector.fs_path`, `alan.settings.mcp`, `alan.settings.skills`, and
  `alan.settings.memory` are absent
- **AND** `alan.yield.*`, `alan.stage.rollback`, `alan.composer.submit`,
  `alan.mount.*`, `alan.settings.posture`, and mutating
  `alan.quartermaster.*` controls require a two-phase `confirmToken`

### Requirement: Work discovery is independent of layout
Quick Open SHALL find authorized working targets—including `Quartermaster`
(`/mnt/package`) and `Memory` (`/mnt/mem`)—regardless of tile visibility. The
Dock SHALL map open windows only.

#### Scenario: Multiple background tasks start
- **WHEN** Root launches children while the user is editing
- **THEN** inline receipts and Quick Open can reveal each child without
  stealing focus, multiplying windows or requiring Namespace
- **AND** a passive digest cannot replace or dismiss a mandatory decision

#### Scenario: Navigate with no sidebar or Activity page
- **WHEN** the user searches from a blank desktop or an open Agent
- **THEN** Quick Open offers projects, attached sessions, explicit attachment,
  Agent focus, work creation, new chat with or without a project,
  `Quartermaster`, `Memory`, `Namespace`, `Agents Monitor`, and `Settings`
  without a second project selector
- **AND** the system bar keeps activity counts, decision access and shutdown
  accounting independent of tile visibility
