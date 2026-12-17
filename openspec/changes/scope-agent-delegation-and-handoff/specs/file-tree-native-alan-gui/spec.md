## ADDED Requirements

### Requirement: Work with an externally operated Process
Alan Dev SHALL discover live Hosts without reading private task data before
attachment and show children of an attached Host. The user SHALL be able to
guide, take over and hand back the same Agent using the existing queue.

#### Scenario: Review another window
- **WHEN** a request from A needs a decision while the user drafts in B
- **THEN** the user can return to A without losing the draft, decide only that request and reject stale decisions

#### Scenario: Close the view
- **WHEN** a user closes a view of a delegated Agent
- **THEN** control and Host ownership remain unchanged
- **AND** after owner exit the GUI cannot silently redirect an old command to another boot
