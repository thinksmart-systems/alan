## ADDED Requirements

### Requirement: Process-scoped revocable operation
The Host SHALL bind delegated writes to one live attachment per boot and Process,
within existing permissions. It SHALL check authority at commit and reserve
human decisions, grant expansion and changes of authority to the owner.

#### Scenario: Revoke buffered input
- **WHEN** the owner takes over after an automation write but before its committing clunk
- **THEN** the stale input or response cannot commit, even after hand-back
- **AND** another attachment cannot use the original grant

#### Scenario: Pause pending ordinary work
- **WHEN** the owner takes over during a turn
- **THEN** the active turn may finish and pending ordinary inputs remain paused for explicit continue or discard
- **AND** hand-back to the original connected delegate neither submits nor resumes work

#### Scenario: Connection ends
- **WHEN** a delegated connection ends
- **THEN** a replacement needs a fresh explicit grant and cannot reuse an old boot reference
