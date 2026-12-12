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

## MODIFIED Requirements

### Requirement: branchfs coordinates CoW workspace candidates without Host paths
`alan-branchfs` (`/mnt/branch`) SHALL allow `BranchRecord` entries to attach opaque `workspace_ref` handles, backing kinds, diff summaries, and check summaries alongside scores and selection state, while rejecting raw Host filesystem paths in `ctl` commands and branch records.

#### Scenario: Candidate workspace metadata publishes through branches without leaking Host paths
- **WHEN** Host Mount Service backs a forked branch with a CoW workspace and records diff and test summaries
- **THEN** `/mnt/branch/branches/<id>` exposes the opaque `workspace_ref`, diff summary, and verifier score
- **AND** no raw Host backing directory path appears in `branches/<id>` or `events`

#### Scenario: Discarding or exiting cleans physical clones while preserving evidence
- **WHEN** a candidate branch is discarded via `ctl` or an interactive instance exits before applying a selected workspace
- **THEN** Host adapters promptly delete discarded clones unless a required delivery is still pending
- **AND** an unapplied winner with changes retains its patch and verifiable delivery evidence before its clone is retired
- **AND** failure to deliver one winner preserves its clone without preventing an attempt to deliver the current selection
- **AND** `/mnt/branch/events` retains the lifecycle audit record
