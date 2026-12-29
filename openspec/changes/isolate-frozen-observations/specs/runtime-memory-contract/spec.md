## ADDED Requirements

### Requirement: Keep reviewed observations within their conversation

The Agent Machine SHALL keep frozen observations and subsequent echoes
out of implicit shared memory projections. An authorized reader of the
conversation SHALL still have the original recording. This restriction
SHALL NOT delete existing memories or grant additional read access.

#### Scenario: An independent conversation starts after a follow-up

- **WHEN** a user attaches frozen evidence, asks another question and opens an independent conversation
- **THEN** automatic handoff, recall material, promotion, flush and Dream inputs do not copy that evidence or subsequent replies from this conversation
- **AND** unrelated conversations can still record their normal continuity

#### Scenario: Compaction drops the original question

- **WHEN** recovery starts from a compacted tail of a conversation containing a frozen observation
- **THEN** implicit projections remain restricted even after a further recovery
- **AND** a fresh independent conversation does not inherit that restriction
