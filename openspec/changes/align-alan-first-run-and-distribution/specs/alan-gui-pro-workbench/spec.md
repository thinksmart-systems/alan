## MODIFIED Requirements

### Requirement: Work discovery is independent of layout
Quick Open SHALL find authorized working targets regardless of tile visibility. The Dock SHALL map windows only.

#### Scenario: Multiple background tasks start
- **WHEN** Root launches children while the user is editing
- **THEN** inline receipts and Quick Open can reveal each child without stealing focus, multiplying windows or requiring Namespace
- **AND** a passive digest cannot replace or dismiss a mandatory decision

#### Scenario: Navigate with no sidebar or Activity page
- **WHEN** the user searches from a blank desktop or an open Agent
- **THEN** Quick Open offers projects, attached sessions, explicit attachment, Agent focus, work creation, new chat with or without a project and Settings without a second project selector
- **AND** the system bar keeps activity counts, decision access and shutdown accounting independent of tile visibility
