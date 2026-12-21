## ADDED Requirements

### Requirement: Compaction ordinals survive recovery
Alan SHALL preserve the cumulative Tape compaction count when persisting and
restoring a committed compaction, including after rewriting the rollout with
only the latest retained summary.

#### Scenario: Recover a checkpoint twice
- **WHEN** a machine with six committed compactions is restored twice without further compaction
- **THEN** the count is six after each restore
- **AND** the next committed compaction advances the count to seven

#### Scenario: Replay legacy evidence
- **WHEN** a compacted item has no count
- **THEN** replay advances the observed count once for that item
- **AND** a failed attempt alone does not advance the count
