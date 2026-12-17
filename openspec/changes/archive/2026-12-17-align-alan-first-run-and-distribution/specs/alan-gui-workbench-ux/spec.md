## MODIFIED Requirements

### Requirement: Lazy project entry and explicit attachment
A project selection SHALL make the project Root accessible without a Wake step. A first submission MAY launch its Host. A terminal remains externally owned.

#### Scenario: More than one instance is available
- **WHEN** the user selects a project with multiple live instances
- **THEN** preserve explicit binding or disambiguate by boot, never silently choose the first directory match
- **AND** keep temporary chats without a project separate from the persistent project Ledger
