## ADDED Requirements

### Requirement: Reuse a checked pure evaluation

Alan SHALL offer an explicit path from a successful pure TypeScript file
evaluation to a checked command proposal. It SHALL preserve the actual
source and input and distinguish an observed result from a user decision.

#### Scenario: The source file changes

- **WHEN** a user tries an eligible pure function and requests reuse
- **THEN** the proposal checks the observed example against the evaluated bytes
- **AND** an edit at the original path cannot silently substitute a new implementation
- **AND** the operation grants no authority and installs no command

#### Scenario: The evaluation cannot become a pure command

- **WHEN** a request depends on ambient reads, effects, a failed run or an unsupported value
- **THEN** no reusable proposal is produced
- **AND** ordinary evaluation without a reuse request retains its existing contract
