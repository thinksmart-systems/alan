## ADDED Requirements

### Requirement: Dream source provenance follows the writable Memory Store

The recorder SHALL derive an optional `memory_store_id` from the Host-provided writable store path. Dream and its progress and evaluation views SHALL accept only recordings whose first header binds the target store. Recovery SHALL preserve eligibility only when the source and the current writable store match.

#### Scenario: Mixed history directory
- **WHEN** a project shares a rollout directory with legacy, read-only or other project recordings
- **THEN** its Dream run and progress count include only recordings with the matching store identifier

#### Scenario: Recovery under another store
- **WHEN** history is resumed with missing or mismatched store identity
- **THEN** the new recording remains ineligible for Dream even if the current process can write to a store
