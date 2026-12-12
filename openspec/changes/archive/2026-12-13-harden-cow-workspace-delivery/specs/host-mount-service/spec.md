## ADDED Requirements

### Requirement: Recoverable isolated file changes
Host Mount Service SHALL preserve a verifiable, versioned change record for a nonempty
handoff or unapplied winner independently of the textual patch and clone lifetime.

#### Scenario: Recover after retirement
- **WHEN** a result includes binary data, a file outside the base blob budget, a symlink or a deletion
- **THEN** the retained change identifies the original base and exact result without reading a later Host version as the original

#### Scenario: Failed delivery
- **WHEN** a required export fails
- **THEN** exit reports the failure and normal cleanup and startup GC preserve the unresolved work

### Requirement: Reproducible candidate inputs
Host Mount Service SHALL preserve one shared starting file tree for each executable
arena under the original grant and fail closed on unsupported fallback.

#### Scenario: Concurrent Host edit between contenders
- **WHEN** the Host changes between two candidate allocations
- **THEN** both candidates start from the same captured bytes with independent writable trees

### Requirement: Recoverable explicit sync
Host Mount Service SHALL bind sync to a fixed change, coordinate Alan writers, check
target identities before applying, and durably record intent before modifying Host files.

#### Scenario: Stale target
- **WHEN** a target diverges after preparation and before its final check
- **THEN** the changed target is preserved and any prior partial application remains inspectable

#### Scenario: Interrupted application
- **WHEN** a sync stops between file operations
- **THEN** subsequent inspection distinguishes observed old, intended and unexpected content without mutating Host files or replaying writes
