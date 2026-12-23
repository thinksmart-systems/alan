## ADDED Requirements

### Requirement: Scoped session opens validate saved grant selection
A Host accepting a saved mount SHALL verify that the requested directory and access match the saved record. If the client supplies a revision, it SHALL match. The verified revision SHALL still match at activation.

#### Scenario: A grant changes during a scoped open
- **WHEN** the saved record is replaced between cwd selection and activation
- **THEN** the Host rejects the stale revision and cleans up any partially opened session
- **AND** the caller cannot acquire the replacement mount by presenting the old revision
