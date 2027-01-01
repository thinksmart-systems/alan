## ADDED Requirements

### Requirement: Linked worktrees preserve isolated full-tree inputs

Host Mount Service SHALL isolate the source checkout's Git state while
preserving its working bytes and build caches across supported clone backends.

#### Scenario: The source is a linked Git worktree
- **WHEN** a Workstream starts with dirty files, untracked files, deletions and warm caches
- **THEN** its isolated tree reflects those inputs and uses its own Git index
- **AND** editing and staging leave the source checkout unchanged and sync excludes Git state and caches

#### Scenario: File contents change without a size or timestamp change
- **WHEN** a workspace or Host edit preserves metadata across handoff and sync
- **THEN** content verification detects divergence from the reviewed version before replacement
- **AND** cleanup preserves the original baseline identity, unresolved delivery and recovery evidence
