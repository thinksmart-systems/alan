## ADDED Requirements

### Requirement: Process replacement and independent Tape continuation
Recovery SHALL derive Machine state and restored action evidence from the same
selected records without executing recorded effects. A Fork SHALL require
current admission and SHALL NOT transfer source permissions, pending work,
provider continuity or spending authority.

#### Scenario: Replace a Process
- **WHEN** a Process resumes from a recorder
- **THEN** its Machine and restored actions reflect one reading of that recorder
- **AND** existing waits and effect evidence retain their Resume semantics

#### Scenario: Explore a historical decision
- **WHEN** a caller selects an authorized committed point for an independent branch
- **THEN** the new execution receives only eligible historical context at that point
- **AND** the source retains ownership of pending work and external effects
