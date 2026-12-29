## ADDED Requirements

### Requirement: Monitor explains attention for the selected project
The desktop Monitor SHALL separate pending request count, Agents with unconfirmed outcomes, running Agents and unread workflow digests for the selected bound local project. Partial or stale evidence SHALL NOT appear as a confirmed zero. Expanding the summary SHALL preserve the destination, draft, ordering, request state and Inbox read markers. It SHALL use existing observations without a new background poll or model request.

#### Scenario: Two projects share a Host
- **WHEN** multiple Agents have similarly titled requests and only some belong to the selected project
- **THEN** the summary counts each distinct visible request by boot, process and request identity for that project and retains its review target

#### Scenario: Project directory is unbound and bound again
- **WHEN** the new binding occupies the same directory as an existing independent Agent
- **THEN** only a session whose Host-reported launch key and directory match the current project contributes to its summary or is selected as its live Workstream
- **AND** an Agent without a launch key remains accessible in the global Monitor without attributing its requests to the project

#### Scenario: Inspection with missing evidence
- **WHEN** an Agent has no current observation or its request coverage is incomplete
- **THEN** the summary identifies the gap and keeps independently verified sources available

#### Scenario: Passive reports
- **WHEN** the user expands a project and subsequently selects another project
- **THEN** unread digest details remain unacknowledged and the previous project's sources are hidden
