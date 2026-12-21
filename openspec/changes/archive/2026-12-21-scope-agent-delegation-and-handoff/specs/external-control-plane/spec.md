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

### Requirement: Attribute versioned input at commit
The Host SHALL mark versioned delegated input from the authorized attachment
as external at commit, regardless of a source supplied by the writer. The
Machine SHALL preserve the optional input source with the message through
queueing, guidance and restoration. Source MUST NOT change permissions,
model roles or scheduling.

#### Scenario: Guidance and hand-back
- **WHEN** an adapter submits work, the desktop user adds guidance and a second delegated input runs after hand-back
- **THEN** both delegated messages retain the external origin while the guidance retains its desktop origin
- **AND** reloading the dialogue restores those sources without replaying submissions or inventing an origin for older messages
