## ADDED Requirements

### Requirement: History recovery preserves input provenance

Clients SHALL search authorized `/agent/history/catalog` entries by project and work, distinguish partial or offline results, and resolve live ownership before restore.

#### Scenario: Restore a past command
- **WHEN** a command is selected from a previous rollout
- **THEN** restore an editable command draft with source provenance. Only explicit resubmission uses a fresh submission identity

#### Scenario: File changes postdate a checkpoint
- **WHEN** the user rolls back conversation state
- **THEN** leave files and external effects unchanged. Require a separate current diff preview and authorization for file restoration
