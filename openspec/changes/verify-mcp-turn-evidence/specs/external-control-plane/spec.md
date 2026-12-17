## ADDED Requirements

### Requirement: Submission and command evidence on the existing MCP surface
The MCP server SHALL return a completed submission's ID with its own answer, keep waits resumable after timeout without replay, and expose available direct command evidence through the existing Client view.

#### Scenario: Queued work and timeout
- **WHEN** two inputs are queued and the caller times out then waits again
- **THEN** each completion is returned separately with its submission ID, stopping at a turn boundary before another queued answer even when waiting for settlement
- **AND** waiting does not execute either input again

#### Scenario: Failing explicit command
- **WHEN** a permitted direct command exits nonzero
- **THEN** the wait reports a tool error even if the turn completed and exposes the command exit, Action path and available preview and presentation truncation indicators
- **AND** refusal before launch does not invent a process exit

#### Scenario: Discover authorized mounts
- **WHEN** a caller lists resources on a live instance
- **THEN** it can discover the selected Agent's namespace and inspect evidence without expanding the Client view or acquiring new grants
