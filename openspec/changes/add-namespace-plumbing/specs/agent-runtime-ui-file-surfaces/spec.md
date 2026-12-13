## ADDED Requirements

### Requirement: Namespace inspection reveals the source of authority

Clients SHALL separate attachment reads, Process mount inventory and Host grants by target. Reading metadata SHALL NOT imply content access. Direct grant operations SHALL require explicit Host mediation for the eligible Root. Child escalation SHALL follow its governed request path.

#### Scenario: Client cannot read a granted path
- **WHEN** the Host reports a grant but the attached Client receives NotFound
- **THEN** display both observations with their sources and prohibit a broader implicit retry

#### Scenario: A stream reconnects
- **WHEN** Output or events are paged or tailed across a gap
- **THEN** resume by owner offset and identity when valid. Indicate gaps, truncation, partial pages and replacement instead of splicing unrelated bytes

#### Scenario: The target changes during editing
- **WHEN** a raw write or structured action targets a revoked or replaced owner
- **THEN** refuse commit, show the stale source and require a fresh explicit action
