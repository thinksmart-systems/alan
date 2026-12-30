## ADDED Requirements

### Requirement: Mobile guidance stays with the selected Alan work
Quick Capture and Workstream replies SHALL guide running Alan work by default.
Only Quick Capture interprets an explicit command prefix. A separate Queue
action SHALL preserve the selected destination and draft. Client access
management SHALL stay in Settings and use the observed authorization revision.

#### Scenario: Guide a running turn from Home or its detail view
- **WHEN** the selected Alan Agent is running and the user sends ordinary text
- **THEN** either view sends one steering input to that Agent without an access change
- **AND** explicitly choosing Queue on the live draft uses follow-up scheduling

#### Scenario: An earlier access action arrives after a change
- **WHEN** the user switches machines or the displayed authorization changes
- **THEN** the stale action cannot grant or revoke writes on the new target
