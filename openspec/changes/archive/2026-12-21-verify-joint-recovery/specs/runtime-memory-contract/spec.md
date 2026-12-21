## ADDED Requirements

### Requirement: Generated memory references identify the source rollout

When a recorder exists, generated truncation markers in memory SHALL
identify its rollout without including its host backing path. Prompt
assembly SHALL project earlier path-based markers before clipping
bootstrap or recall text and SHALL leave the stored records unchanged.

#### Scenario: Resume after interruption
- **WHEN** a long turn is shortened into a handoff and recalled after restart
- **THEN** the marker preserves the rollout identifier and omits the host directory

#### Scenario: Read a marker created by an older build
- **WHEN** an earlier marker contains an absolute rollout path
- **THEN** bootstrap and recall omit that path and retain the identifier when recoverable
- **AND** ordinary text outside the marker and the original file remain unchanged
