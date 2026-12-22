## ADDED Requirements

### Requirement: Continue work without implicit delivery
The desktop SHALL preserve the destination of a draft or reference and require the user to send it.

#### Scenario: A local Steer missed the turn
- **WHEN** the Host confirms the specific Steer arrived too late or had no active generation
- **THEN** offer the original text in that Agent's saved drafts with a preview and an explicit restore action
- **AND** preserve a newer draft and its mounts, never submit again automatically, and never infer non-delivery from queue disappearance, a failed shared turn or a lost acknowledgement

#### Scenario: Return to a conversation
- **WHEN** Quick Open offers live work and history
- **THEN** distinguish returning to a live window from browsing or resuming saved work without launching a duplicate Agent

#### Scenario: Follow a result to its source
- **WHEN** a shell result reports an explicit mounted file location
- **THEN** offer to inspect it in the source Host's Namespace, retaining the on-demand Diff for changes
- **AND** show the selected file and line range when choosing an Ask Alan destination and recheck access before inserting the reference
