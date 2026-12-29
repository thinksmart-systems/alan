## ADDED Requirements

### Requirement: Read-only audit of existing Memory Store sources

Alan SHALL audit a single explicitly selected domain by comparing recorded rollout references against the first metadata header of each available recording. The report SHALL distinguish same-store, foreign-store and unknown evidence per source, separate Dream processing history from current citations and never change memory, Dream state, revisions or recordings.

#### Scenario: Existing topic has mixed evidence
- **WHEN** a topic cites recordings from this store and a different writable store
- **THEN** the CLI identifies the affected target-relative note and the position and classification of each citation
- **AND** neither text nor JSON exposes foreign paths, recording bodies or memory contents

#### Scenario: Nested topics and recorded handoffs
- **WHEN** a domain contains nested notes, a latest handoff, episodic records and daily logs
- **THEN** the audit checks nested note citations and the fixed leading record fields of handoffs and episodic records without following links or scanning revisions, working memory or pending inbox items
- **AND** quoted headers in message bodies do not count as citations
- **AND** each daily log produces a document-level unknown finding because its appended entries lack unambiguous boundaries

#### Scenario: Incomplete history
- **WHEN** a reference is malformed, unavailable, ambiguous or lacks a valid original store identifier
- **THEN** the audit reports unknown provenance and does not infer ownership from a filename, project path or later header

#### Scenario: Processing without a surviving citation
- **WHEN** a foreign rollout remains in the Dream processing watermark but no current note cites it
- **THEN** the audit identifies historical processing separately and does not attribute any current note to that recording

#### Scenario: Missing store
- **WHEN** the selected domain has no existing store
- **THEN** inspection reports the absence without initializing that store
