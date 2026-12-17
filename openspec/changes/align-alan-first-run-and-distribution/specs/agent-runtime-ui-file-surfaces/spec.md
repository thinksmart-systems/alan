## MODIFIED Requirements

### Requirement: Usage is projected under `machine/ui/usage`
The Agent Runtime SHALL project a bounded usage snapshot at `machine/ui/usage` with
turn and session input, cached-input, output and reasoning token counts, the model
context window and an optional cost with provenance, and SHALL append an ordered
update record to the Agent event stream. A runtime measuring model calls SHALL
include the accumulated wall time of generations reporting usage this turn as
optional `generation_ms`. The snapshot SHALL carry no authority.

#### Scenario: A turn completes
- **WHEN** a generation turn finishes with usage accounting
- **THEN** the usage file reflects the turn and session totals
- **AND** a renderer reading older surfaces continues to work unchanged

#### Scenario: Multiple model calls in one turn
- **WHEN** a tool runs between two model calls reporting usage
- **THEN** generation time includes model wait and excludes the intervening tool
- **AND** the next turn clears this timer while preserving session totals
