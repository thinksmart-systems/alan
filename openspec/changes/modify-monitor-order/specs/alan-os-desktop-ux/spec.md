## ADDED Requirements

### Requirement: Try and keep a local Monitor order

The Monitor SHALL let the user evaluate a local draft on frozen inputs without changing Agent behavior, suppressing decision alerts, losing drafts, navigating away or invoking a model.

#### Scenario: Try unknown effects first

- **WHEN** two rows are compared and the user tries unknown first
- **THEN** show positions before and after one stable partition of the captured list, preserving built-in order within each group
- **AND** any missing, denied, stale or incomplete observation preserves the built-in order for the whole list and explains the gap
- **AND** a refresh cannot replace captured facts or silently apply an obsolete draft

#### Scenario: Specify an example and adopt locally

- **WHEN** the user specifies the desired order for the selected pair and saves it
- **THEN** replay the minimal example against a candidate without retaining private row contents or activating that candidate
- **AND** explicit adoption changes only this local Monitor and requires a compatible current revision and passing examples

#### Scenario: Restart and undo

- **WHEN** the user restarts and undoes the accepted selection
- **THEN** restore the previous binding without repeating work
- **AND** conflicting writers or unsupported data cannot be silently overwritten
