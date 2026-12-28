## ADDED Requirements

### Requirement: Independent Process recovery has scoped direct-source evidence

The Agent Runtime Service SHALL present only authorized scoped history
and SHALL identify a ready recovered Process by its boot, PID, project
scope, direct source and distinct current recording through its aP view.
A Root receipt SHALL NOT establish independent recovery.

#### Scenario: Two similar histories and an unrelated Root

- **WHEN** the owner resumes the older of two similar histories in the same project
- **THEN** the independent Process identifies that exact source and a new recording
- **AND** no other project's history, pending approval or authority is imported
