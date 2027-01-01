## ADDED Requirements

### Requirement: Authors can test a command against its real contract
Alan SHALL expose actual input and result contracts, including unavailable
facts. It SHALL support factoring a simple bounded batch through a named
JavaScript or typed Rust function and identify the failing definition and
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
Alan SHALL let authors check a pure JavaScript computation from Code Mode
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
