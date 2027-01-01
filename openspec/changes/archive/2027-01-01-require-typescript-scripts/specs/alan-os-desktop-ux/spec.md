## ADDED Requirements

### Requirement: Transition script commands as a complete library

The desktop SHALL preserve original data and publish the TypeScript
library only when every retained program, binding and historical
snapshot has been verified. New script definitions SHALL be TypeScript.

#### Scenario: An old pin cannot migrate
- **WHEN** the active source checks but one retained pin or undo entry fails
- **THEN** the original file remains unchanged and the whole transition stops

#### Scenario: Finish once
- **WHEN** every retained entry verifies and the source remains current
- **THEN** a single publication preserves the original and all relationships
- **AND** reopening and undo use the migrated definitions without executing old script source

## MODIFIED Requirements

### Requirement: Reprogrammable commands share a bounded execution contract
Alan SHALL support offline TypeScript and typed Rust commands over explicit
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

### Requirement: Authors can test a command against its real contract
Alan SHALL expose actual input and result contracts, including unavailable
facts. It SHALL support factoring a simple bounded batch through a named
TypeScript or typed Rust function and identify the failing definition and
example on a failed check without including private values in diagnostics.

#### Scenario: Test a helper on a batch
- **WHEN** the author extracts a simple operation on each of 128 small integers
- **THEN** the inline and imported versions produce the same values
- **AND** excessive work and precision loss are still rejected

#### Scenario: Diagnose a failed check
- **WHEN** a nested definition fails on a saved example
- **THEN** the author can locate the failure and distinguish type, budget and build errors without revealing the input

#### Scenario: Inspect the data available to a command
- **WHEN** the author requests the contract of a supported use
- **THEN** it matches the projected data and describes missing evidence and the expected result

### Requirement: Authors can reuse ordinary source without acquiring authority
Alan SHALL let authors check a pure TypeScript computation from Code Mode
as a reusable command over explicit values and compare ordinary source
against a retained legacy rule before adopting a change.

#### Scenario: Reuse one-off source
- **WHEN** the author checks the same computation with new examples
- **THEN** the source is reusable without carrying over credentials, handles or access to the namespace
- **AND** adoption remains a separate user decision

#### Scenario: Replace a legacy rule
- **WHEN** the same rule is expressed as an ordinary function
- **THEN** compare retained examples and current inputs before replacement
- **AND** reject a mismatch, preserve pins and support undo after a successful change

#### Scenario: Identify a broken source before trying an example
- **WHEN** a source file cannot be resolved for a named definition
- **THEN** the author sees the safe failure reason and, when available, the definition and module
- **AND** the error hides unsafe labels, private paths and raw host diagnostics
