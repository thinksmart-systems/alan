## ADDED Requirements

### Requirement: Reconcile each claimed outcome with the original goal
The Workstream owner SHALL check applicable requirements against authorized evidence for the exact goal and artifact revisions. Root SHALL distinguish execution, verification, integration, release and user acknowledgement.

#### Scenario: A repair succeeds without permission to commit
- **WHEN** the requested reproduction and checks pass on the changed working copy and the user required uncommitted work
- **THEN** report the verified local repair and preserve the edits without committing or claiming integration

#### Scenario: Evidence is insufficient
- **WHEN** a Worker reports success but a required check failed, was skipped, belongs to another revision or is unavailable
- **THEN** withhold acceptance and identify the failed or unverified requirement
- **AND** neither an exit status nor a retained summary can substitute for current evidence after restart

#### Scenario: External delivery is part of the goal
- **WHEN** the requested outcome includes merge, publication or validation of a released build
- **THEN** verify each applicable claim against its actual destination and version
- **AND** keep overall completion pending while any required subgoal lacks verification

### Requirement: Bound autonomous correction
The owner SHALL limit an eligible correction to one additional attempt per failed goal revision within the original scope, lifetime and budget, including across reconnects.

#### Scenario: A known failure has a reversible remedy
- **WHEN** the owner can repair a verified failure within current authority
- **THEN** retain the original requirements, record the attempt and independently recheck the new artifact
- **AND** stop on a second failure, exhausted budget, changed authority or uncertain external effects
