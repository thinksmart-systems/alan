## ADDED Requirements

### Requirement: Interrupted Tool effects retain uncertainty across turns

The Agent Machine SHALL represent missing Tool responses as unknown in model
input without inventing durable results. For tracked effects it SHALL require
explicit replay confirmation before executing the same unresolved request
fingerprint, including after a new turn or Process recovery.

#### Scenario: Host exits between commit and response

- **WHEN** a recovered Tool batch lacks one response
- **THEN** model input pairs that call with an unknown outcome and preserves other responses
- **AND** continuing the queue or extending the budget does not authorize another execution

#### Scenario: User rejects a retry

- **WHEN** the next turn proposes the same unresolved request and the user rejects replay
- **THEN** no new effect is dispatched and the earlier uncertainty remains
- **AND** an unrelated request remains subject to its own policy and effect checks
