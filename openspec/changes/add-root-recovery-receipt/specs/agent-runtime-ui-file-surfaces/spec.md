## ADDED Requirements

### Requirement: Root recovery reports its immediate source
The Agent Runtime Service SHALL expose an optional `resumed_from_rollout_id` in `/agent/history/catalog` only for the running Root Agent Process that replayed that source into the current durable rollout.

#### Scenario: The new Root finishes recovery
- **WHEN** a ready Root owns the new rollout and a complete authorized catalog identifies both that recording and its inactive source
- **THEN** the catalog pairs `current_rollout_id` with the direct source metadata ID in `resumed_from_rollout_id`

#### Scenario: The source cannot be confirmed
- **WHEN** startup is pending or failed, a different Root is active, or the catalog cannot establish both identities in the current scope
- **THEN** the catalog omits the source field
- **AND** reading the catalog neither schedules a switch nor replays input
