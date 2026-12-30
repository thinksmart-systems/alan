## ADDED Requirements

### Requirement: Inspect work by admitted input
The desktop SHALL link committed Chat messages to the corresponding unfiltered Tape record within the same Process and Agent. It SHALL display matched action receipts with their input, keep other receipts independently inspectable and preserve the original results.

#### Scenario: Duplicate input text
- **WHEN** a reader follows the second of two identical inputs
- **THEN** the Tape reveals that record and provides a return to that message without submitting anything

#### Scenario: Unassigned action
- **WHEN** the event stream does not associate a receipt with an admitted input
- **THEN** the receipt remains visible without a fabricated input, frame or rollback target

#### Scenario: Reader returns
- **WHEN** the reader inspects another Agent and returns
- **THEN** the initial Agent retains its Tape selection, filter and reading position separately from Chat

### Requirement: Retained history beyond live previews
The desktop SHALL make earlier retained Tape records, messages and action receipts browsable and searchable through the same scoped Session independently of live preview budgets. It SHALL distinguish a captured range from new work, absent matches and unavailable sources.

#### Scenario: A reader follows work beyond the live window
- **WHEN** a reader opens history after more than 200 messages, 200 frames and 40 receipts
- **THEN** bounded pages can reach the first retained message and receipt without retargeting the composer or materializing the full transcript in the view

#### Scenario: Find an older result
- **WHEN** the reader searches for text outside the visible range
- **THEN** records from earlier ranges can match and carry a source offset or receipt ID, and a previously pinned excerpt is preserved for explicit comparison

### Requirement: Follow work across executions
The Tape SHALL show explicitly attributed project dispatches separately from scheduled run summaries and current liveness. The desktop SHALL validate an assignment against the Root action and child run before linking it to a Chat input. It SHALL reuse the existing Workstream eligibility checks for continuation.

#### Scenario: A later execution uses the same title
- **WHEN** multiple dispatches share a stream, role or Process number
- **THEN** each run preserves its own run identifier and only a verified current child can be opened as live

#### Scenario: Review without sending
- **WHEN** a reader checks a previous result or eligible checkpoint
- **THEN** the recorded source and continuation choices remain distinct, and a new task requires explicit submission against a current eligible revision

### Requirement: Inspect a selected record without implicit recovery
The desktop SHALL show one selected Tape detail inline or alongside its list based on actual tile width. It SHALL distinguish related submissions by recorded identity, and require a revision-bound preview and confirmation for checkpoint rollback.

#### Scenario: Follow steering inputs
- **WHEN** a report identifies multiple admitted submissions
- **THEN** each uniquely matching earlier input in the loaded records can be visited in order and ambiguous or absent IDs are not linked

#### Scenario: Review an old checkpoint
- **WHEN** a reader opens the checkpoint
- **THEN** the preview identifies remaining inputs affected by conversation rollback, explains that files and external actions stay unchanged, and no stale confirmation can dispatch
