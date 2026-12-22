## ADDED Requirements

### Requirement: Runtime decisions use execution evidence
Alan SHALL preserve unfinished Tool requests across budget waits, distinguish data from operations in built-in approval, and use durable execution state for history. Ordinary batches SHALL share budget admission. Adapter errors and declared requirements SHALL be evaluated using typed causes and actual bindings.

#### Scenario: A call identifier recurs
- **WHEN** a fresh request reuses an earlier turn's identifier at a budget stop
- **THEN** the retained batch includes that request and excludes settled work

#### Scenario: Documentation quotes a sensitive operation
- **WHEN** an authorized read searches documentation for the name of a privileged command
- **THEN** the search alone does not trigger privilege escalation and actual elevation still requires authority

#### Scenario: Resume preview
- **WHEN** a pending effect settles and the task later pauses for budget
- **THEN** history shows the budget wait and only unresolved effects remain uncertain

#### Scenario: Adapter failure or missing grant
- **WHEN** a permanent failure mentions transport terms or a shell is present without the required service
- **THEN** those words do not authorize retries or satisfy the service requirement

#### Scenario: Non-secret MCP configuration
- **WHEN** a manifest declares a tokenizer setting or a max token count
- **THEN** the name alone does not trigger token credential rejection
- **AND** credential headers, credential variables and Host control variables remain restricted

#### Scenario: Bind a directory before continuing a budget pause
- **WHEN** a user explicitly selects an authorized directory while the only pending decision is the current task budget wait
- **THEN** the selection takes effect without approving the extension or dispatching any work
- **AND** running work and unrelated pending approvals still block directory changes
