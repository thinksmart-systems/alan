## MODIFIED Requirements

### Requirement: Agent control surface matches the presentation
`Alan.app` SHALL expose desktop controls matching the Namespace Switcher, centered `Alan` Dynamic Island, Agents Monitor Tile, contextual `Files` preview actions, and confirmation-gated `alan.quartermaster.*` and `alan.memory.*` Channel A controls, report status at `alan.topbar.status`, accept `system`, `light` and `dark` for `alan.settings.theme`, and preserve `alan.yield.*` bindings, confirmation gates, and Channel B restrictions.

#### Scenario: Retired controls are absent and guarded controls still require confirmation
- **WHEN** an `nsh-agent/0.3` caller snapshots Channel A
- **THEN** the sidebar and Activity disclosures, `alan.rack.layout`, `alan.rack.bay_pinned`, `alan.settings.style`, `alan.settings.sound`, `alan.viewport.rack_layout`, `alan.viewport.bay_pinned`, `alan.stage.home`, `alan.home.activity_table`, `alan.viewport.bay_open`, `alan.inspector.fs_path`, `alan.settings.mcp`, `alan.settings.skills`, and `alan.settings.memory` are absent
- **AND** `alan.yield.*` controls remain bound through the Agents Monitor Tile
- **AND** `alan.yield.*`, `alan.stage.rollback`, `alan.composer.submit`, `alan.mount.*`, `alan.settings.posture`, and mutating `alan.quartermaster.*` controls require a two-phase `confirmToken`
