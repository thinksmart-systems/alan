## ADDED Requirements

### Requirement: Transition script commands as a complete library

The desktop SHALL preserve original data and publish the TypeScript
library only when every retained program, binding and historical
snapshot has been verified. New script definitions SHALL be TypeScript.

#### Scenario: An old pin cannot migrate
- **WHEN** the active source checks but one retained pin or undo entry fails
- **THEN** the original file remains unchanged and the whole transition stops

#### Scenario: Finish once
- **WHEN** every retained entry verifies and the source remains current
- **THEN** a single publication preserves the original and all relationships
- **AND** reopening and undo use the migrated definitions without executing old script source
