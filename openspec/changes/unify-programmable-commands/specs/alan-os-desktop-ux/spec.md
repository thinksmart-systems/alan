## ADDED Requirements

### Requirement: Reprogrammable commands share a bounded execution contract
Alan SHALL support offline JavaScript and typed Rust commands over explicit
values, preserve existing command revisions and keep adoption under user
control. Authoring SHALL use existing grants and require no manually
provisioned build session.

#### Scenario: Another author reuses a result
- **WHEN** two independent sources contain the same private name
- **THEN** the author can compose them without changing either source
- **AND** evaluation checks their dependencies and examples without installing anything

#### Scenario: Change a built-in while using it
- **WHEN** a user finds a shipped command or a saved one by name
- **THEN** the same actions expose its source, revision and examples and compare a candidate on captured data
- **AND** the user can apply, reuse and undo it without losing the original

#### Scenario: Preserve working definitions
- **WHEN** replay differs or a command exceeds its execution budget
- **THEN** Alan rejects the candidate and preserves the last accepted definition and pinned uses
