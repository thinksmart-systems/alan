## ADDED Requirements

### Requirement: Focus discovery reports Agent Monitor counts
The read-only `alan.session.focus` projection SHALL include the current Monitor counts for live, external, running, held or paused, and attention-needed Agents.

#### Scenario: An external Agent awaits a grant
- **WHEN** the desktop observes a delegated Agent awaiting its owner's approval
- **THEN** the aggregate includes the external Agent and its need for attention
- **AND** the aggregate contains no transcript or approval controls
