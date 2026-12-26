## ADDED Requirements

### Requirement: Preserve the identity and order of desktop interactions

A scoped launch SHALL retain its tile without transiently opening Root. Chat SHALL
place queued follow-ups after live output and scope the action summary to the
current admitted input. Deferred internal actions alone SHALL NOT imply a paused
user queue. Tape SHALL show retained actions without creating rollback targets.

#### Scenario: A follow-up arrives during generation

- **WHEN** the first response is streaming and a second input is queued
- **THEN** the live response precedes the follow-up before and after its admission
- **AND** prior action receipts remain inspectable in Tape

#### Scenario: A temporary view starts

- **WHEN** the companion attaches the host to start a scoped conversation
- **THEN** the original tile displays the submitted input through the transition
- **AND** an explicit second view is still possible
