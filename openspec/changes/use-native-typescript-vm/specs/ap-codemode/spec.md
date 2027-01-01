## ADDED Requirements

### Requirement: Confined native TypeScript evaluation
Alan SHALL check and execute scripts in the upstream nshs native VM
without a JavaScript fallback. Each invocation SHALL retain the caller's
limits and expose only the capabilities of the selected execution path.

#### Scenario: A pure function is reused
- **WHEN** a user saves a typed computation from a project file
- **THEN** it operates on explicit values without access to the namespace
- **AND** mutable script state is fresh on every evaluation

#### Scenario: An async script fails to type-check
- **WHEN** a script contains an invalid call after a valid read
- **THEN** the worker reports the source error before making any request

#### Scenario: Terminate a busy script
- **WHEN** a caller cancels or the worker exceeds its budget
- **THEN** the host stops the invocation and no alternate engine starts
