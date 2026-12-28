## ADDED Requirements

### Requirement: Returning clients distinguish execution history from current evidence

Authorized desktop and mobile clients SHALL present the selected work's
recorded actions, current environment, validity of results and outstanding
decisions with source and coverage. Opening the view SHALL be read-only.
The view SHALL NOT confer authority or imply current verification from a
model claim, stale receipt, last snapshot or matching name.

#### Scenario: The disk predates a successful check

- **WHEN** the Workstation has rolled back since a recorded success
- **THEN** the earlier result remains historical and the affected current artifacts are unverified until checked
- **AND** an external operation with no conclusive receipt remains unresolved without reissue

#### Scenario: The Host is unreachable or a source cannot be read

- **WHEN** a client cannot establish fresh coverage
- **THEN** the client identifies the gap, labels any permitted retained information historical and disables affected actions
- **AND** no missing source is counted as a verified all-clear

### Requirement: One current decision is shared by authorized views

Actionable counts SHALL reflect distinct current requests. A paused Process
without a request SHALL NOT count as an approval. The owning service SHALL
reject stale authority, stale targets and duplicate resolution.

#### Scenario: Two devices open the same decision

- **WHEN** one device answers while the other still displays the original request
- **THEN** only one decision takes effect and both views converge when refreshed
- **AND** a lost response never causes an automatic resubmission

#### Scenario: A device returns to a different boot

- **WHEN** the previous PID is reused after a restart or the original lease expires
- **THEN** the client invalidates old controls and resolves the authorized target again before offering action
