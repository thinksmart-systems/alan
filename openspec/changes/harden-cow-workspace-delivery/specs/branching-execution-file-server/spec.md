## ADDED Requirements

### Requirement: Physical fork lineage
BranchFS SHALL pass the visible parent's workspace identity to the Host adapter and
preserve its file changes when creating a child.

#### Scenario: Nested candidate
- **WHEN** a child is provisioned from a parent with isolated edits
- **THEN** the child starts with those edits and subsequent writes leave the parent and Host unchanged

### Requirement: Read-only delivery diagnostics
BranchFS SHALL expose bounded delivery state for attached candidates through its existing
file tree without exposing private Host paths or authorizing writes.

#### Scenario: Unresolved delivery
- **WHEN** a client inspects a candidate with unresolved sync evidence
- **THEN** the result indicates recovery is required and inspection neither retries sync nor deletes evidence
