## ADDED Requirements

### Requirement: Select a verified historical Tape boundary
Quick Open and Tape handoffs SHALL distinguish continuing the same work,
starting from a quoted result and forking verified history. The desktop
SHALL present the selected turn and time and state which environment is
used. Selecting a point SHALL NOT submit work or alter the original draft.

#### Scenario: Several verified points exist
- **WHEN** a read-only Workstream exposes multiple authorized points
- **THEN** Quick Open offers one Tape Fork action for the Workstream
- **AND** the user can select an earlier point before explicitly submitting a task

#### Scenario: Older service or unavailable point
- **WHEN** the source has no eligible points or the selected identity is stale
- **THEN** the desktop makes that Fork unavailable
- **AND** the user can still use separately eligible operations without an automatic fallback

### Requirement: Read collaboration in one Agent's Tape

The desktop SHALL keep one ordered frame history per Agent. It SHALL show
attributed work beside its input, preserve the original frame index and
expose the underlying receipt. It SHALL keep unassigned actions separate.
Reading another Agent's Tape SHALL NOT redirect the current Composer.

#### Scenario: An assignment finishes while Tape is open
- **WHEN** a Root receives an action receipt for a background child
- **THEN** the desktop distinguishes a sent task from a terminal outcome
- **AND** only a matching dispatch, action, PID and run can supply that outcome
- **AND** a reused PID cannot keep an earlier live navigation target

#### Scenario: A large team has one pending question
- **WHEN** current observations identify a waiting member under a live coordinator
- **THEN** the collapsed team shows the pending question and offers that member's Tape
- **AND** siblings outside the coordinator's subtree do not contribute
- **AND** ordinary reads may collapse while failures stay visible

#### Scenario: A branch's source has moved on
- **WHEN** a retained Tape point uniquely matches the recorded Fork origin
- **THEN** the desktop shows the source and original turn with an independent branch
- **AND** a quoted result, missing point or ambiguous origin cannot draw that branch
- **AND** the origin is never presented as a checkpoint on an unrelated Agent's Tape
