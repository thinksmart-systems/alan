## ADDED Requirements

### Requirement: Review a live Workstream question at Root

The desktop SHALL group a live team under its nearest identified Workstream
owner on the same boot in the default Monitor list. Operators SHALL be able
to inspect individual members and route an eligible pending review to Root.
The original Agent and the exact current request SHALL remain the reply target.

#### Scenario: Large live team

- **WHEN** a coordinator has many live descendants and one needs input
- **THEN** the default list shows the team once with the pending item visible
- **AND** disclosure exposes each member while Agent filters remain available

#### Scenario: Same question on two Agents

- **WHEN** the operator picks the second Agent's reviewable question
- **THEN** Root presents that request without creating a new chat with the child
- **AND** only explicit submission can deliver the answer to that Agent

#### Scenario: Unrelated or replaced request

- **WHEN** Root ownership cannot be verified
- **THEN** Monitor retains its own review path
- **AND** a replaced request cannot inherit the earlier selection or answer

#### Scenario: Check a decision against its source

- **WHEN** the operator opens Tape from a pending child decision in Root
- **THEN** the neighboring Tile follows the child's Tape and leaves Root's chat and answer drafts intact
- **AND** switching to a different decision keeps the first Tape pinned to its source
