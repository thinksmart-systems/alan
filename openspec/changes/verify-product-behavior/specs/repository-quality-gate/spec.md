## ADDED Requirements

### Requirement: Block delivery on product regressions

The repository quality gate SHALL require the offline product suite for Rust or GUI changes and for changes to its workflow. The Beta workflow SHALL require that suite on its own revision before release.

#### Scenario: A required product job fails or is skipped

- **WHEN** the change requires the product suite and its job does not succeed
- **THEN** the aggregate check fails and the Beta release requires its own successful run
- **AND** diagnostic artifacts exclude raw messages, profiles and credentials
