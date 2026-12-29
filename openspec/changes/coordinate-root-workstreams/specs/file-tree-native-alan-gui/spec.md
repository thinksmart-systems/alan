## ADDED Requirements

### Requirement: Root conversation surfaces actionable decisions
The desktop SHALL surface a pending decision within Root without a new user turn, preserve the draft and validate the original target before answering.

#### Scenario: Two live project requests
- **WHEN** the user inspects one request from Root while two projects need decisions
- **THEN** repeated observations produce one actionable entry for that request
- **AND** an explicit answer affects only the selected request, leaving the draft and other request intact

#### Scenario: Stale or incomplete observation
- **WHEN** the request changes or its owner is no longer available
- **THEN** an old selection cannot answer the replacement or establish that the work is clear

#### Scenario: Return before the intermediate Agent responds
- **WHEN** the user moves from A to B and back to A before B publishes a snapshot
- **THEN** the desktop can show A’s cached conversation but must wait for an observation of the current focus before enabling its controls
- **AND** an answer in transit cannot target a waiting request on another Host, even when the request text and local identifier match
