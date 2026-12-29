## ADDED Requirements

### Requirement: Read bounded Machine effect evidence

The continuity observation SHALL identify a complete set of latest tracked Tool effects for that Machine when available. Each operation has an opaque ID and recorded outcome at a common revision. Coverage refers only to this Machine index.

#### Scenario: Observation during execution or recovery

- **WHEN** the client reads continuity for the matching boot and Agent
- **THEN** applied, failed and explicitly unknown outcomes remain distinct and replayed records supersede earlier records for the same delivery
- **AND** live unfinished checkpoints, unavailable data, malformed records and overflow cannot produce a complete set
- **AND** the projection excludes arguments, fingerprints, idempotency keys and results
