## ADDED Requirements

### Requirement: Work requests preserve intent

Root SHALL distinguish an unbound view, an explicit independent child and an independent Host. It SHALL validate grants, isolation, leases and budgets before dispatch and expose its decision.

#### Scenario: New receives a first operation
- **WHEN** a blank view opens within a project
- **THEN** it inherits only an environment reference and creates no Process, Host or Ledger record until needed by an operation

#### Scenario: Explicit New Agent is retried
- **WHEN** the same creation request arrives twice
- **THEN** resolve one independent child or report pending or refused without silently reusing unrelated work or duplicating a child

#### Scenario: Work moves into the background
- **WHEN** Root delegates while the user keeps working
- **THEN** return an inline receipt with name, child PID when assigned, status and focus action. Allow naming an eligible ad hoc child with evidence intact and archive completed one-off work

#### Scenario: Input goes directly to a child
- **WHEN** the user addresses a live child
- **THEN** deliver within current scope, synchronize scope and status with Root and route sibling dependencies through the existing typed handoff

### Requirement: Work discovery separates focus from continuity

The service SHALL expose visible Workstreams at `/mnt/work` independently of views. Resume SHALL verify the project, lease, checkpoint and current authority. Fork SHALL create independent work linked to the source checkpoint.

#### Scenario: Two boots report the same name
- **WHEN** a user selects a search result
- **THEN** disambiguate the owners and revalidate before focus. Prefer the live Process even after a completed turn and refuse stale identity

#### Scenario: A scheduled run holds the lease
- **WHEN** interactive continuation competes with Cron
- **THEN** show the holder and prevent a second writer. After release resume eligible idle work in a fresh Process

#### Scenario: Fork while a source is live
- **WHEN** an authorized checkpoint is selected
- **THEN** retain the original and isolate the new identity, context and effects without copying approvals
