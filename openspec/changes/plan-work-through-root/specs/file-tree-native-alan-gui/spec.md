## ADDED Requirements

### Requirement: Keep planning and decisions in Root
The native desktop SHALL preserve explicit input controls, focus, drafts and manual inspection while reviewing inferred work. A proposal SHALL NOT grant access.

#### Scenario: Explicit input and uncertain proposals
- **WHEN** the user chooses a command, Agent override, steering, direct address or manual delegation
- **THEN** preserve the chosen path without extra planning inference
- **AND** keep an unresolved addressed draft intact without submitting it to an inferred owner

#### Scenario: An access decision is necessary
- **WHEN** a proposed task needs fresh folder access
- **THEN** show the exact destination, goal and requested access in Root and require confirmation
- **AND** invalidate the review on changes and keep the draft on cancellation

#### Scenario: Two independent goals are explicit
- **WHEN** the user requests separate checks in A and B and multi-goal planning is enabled
- **THEN** review the split in Root with one unambiguous owner per subgoal and preserve each applicable constraint
- **AND** never send the entire instruction to the first owner or launch ambiguous work

### Requirement: Group attention without conflating distinct decisions
The desktop SHALL group routine updates by goal, retain individual receipts and surface blocking decisions with their consequence and original request identity.

#### Scenario: Quiet progress and one real blocker
- **WHEN** routine progress, duplicate events and a blocking question arrive during unrelated work
- **THEN** surface the question once without opening Monitor, taking focus, overwriting a draft or scheduling idle inference
- **AND** revalidate the original request before answering and keep direct inspection available

#### Scenario: An observation gap spans a restart
- **WHEN** a source disconnects and later reconnects with a new question of the same title
- **THEN** show incomplete coverage until reconciliation, retain the new question and suppress only duplicates of the same request and revision
- **AND** snoozing an alert does not cancel the underlying work

#### Scenario: One result is acknowledged
- **WHEN** the user acknowledges one verified result in a group and reopens the desktop
- **THEN** retain unacknowledged siblings and their individual evidence without resurfacing the acknowledged result
