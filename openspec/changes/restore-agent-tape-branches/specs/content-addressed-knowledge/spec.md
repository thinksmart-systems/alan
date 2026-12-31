## ADDED Requirements

### Requirement: Recoverable Tape boundaries
A recoverable Agent Tape checkpoint SHALL pin a versioned, verified prefix.
The reader SHALL reject missing, damaged or unsupported dependencies and SHALL
NOT follow a live source head when restoring a pinned prefix.

#### Scenario: Source advances
- **WHEN** the source has advanced through F and a branch selects C
- **THEN** the branch reconstructs the effective Tape through C
- **AND** appending D′ preserves the source and shares the immutable prefix

#### Scenario: Evidence is incomplete
- **WHEN** the retained records cannot establish the complete effective context
- **THEN** the system refuses to offer that boundary as a recoverable point
