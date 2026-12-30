## ADDED Requirements

### Requirement: Extend a personal method without rebuilding the desktop

Alan SHALL let the user inspect a method, give a selected Agent a reviewed
copy, compare a proposed change on the original work and choose whether to
adopt it. A pure Rust implementation SHALL compose by the ordinary call
mechanism and have a bounded, revocable execution lifetime.

#### Scenario: Review a reply in context

- **WHEN** the selected Agent returns a method for the reviewed request
- **THEN** I can compare it without copying a document
- **AND** a different recipient, stale input or changed base cannot silently substitute a result

#### Scenario: Extend a calculation

- **WHEN** an operation is missing from the installed language
- **THEN** Alan can build a confined Rust candidate, test it against retained examples and call it in another definition
- **AND** a rejected build, failed test, revoked revision or exceeded budget cannot replace working behavior
- **AND** I can inspect the source, retain an older version and undo a change

#### Scenario: Use the result again

- **WHEN** I choose a saved method as a command
- **THEN** I can see which work it evaluated, inspect the result and revisit the definition without installing a special control
