## ADDED Requirements

### Requirement: Work with an externally operated Process
Alan Dev SHALL discover live Hosts without reading private task data before
attachment and show children of an attached Host. The user SHALL be able to
guide, take over and hand back the same Agent using the existing queue.

#### Scenario: Control an attached Agent from Agents Monitor
- **WHEN** the user selects Take Over or Hand Back in Agents Monitor
- **THEN** target the displayed boot, Process and delegation revision using the same authority checks as Chat
- **AND** a stale selection cannot transfer control of another Agent or resume queued input

#### Scenario: Review another window
- **WHEN** a request from A needs a decision while the user drafts in B
- **THEN** the user can return to A without losing the draft, decide only that request and reject stale decisions

#### Scenario: Close the view
- **WHEN** a user closes a view of a delegated Agent
- **THEN** control and Host ownership remain unchanged
- **AND** after owner exit the GUI cannot silently redirect an old command to another boot

### Requirement: Attribute each message independently of current control
Chat SHALL show the origin of each versioned desktop or delegated input from
the committed message. The Host SHALL override any origin claimed by a delegated
writer. Display provenance MUST NOT grant authority or change the model role.
Alan replies and ordinary prompts SHALL use regular body typography, including
during streaming. Shell commands SHALL retain monospace styling.

#### Scenario: Guidance between two external submissions
- **WHEN** an external agent submits work, the desktop user adds guidance and a queued external input runs after hand-back
- **THEN** both external prompts carry a visible External agent label, the user's guidance is right-aligned and Alan replies flow as left-aligned Markdown without a repeated byline
- **AND** this distinction survives reattachment and restoration without inferring authorship from text or current control

#### Scenario: Earlier records lack origin
- **WHEN** a user-role message lacks a recognized origin
- **THEN** Chat uses a neutral Input label without attributing it to the user or naming an external client

#### Scenario: Read a short reply in a narrow tile
- **WHEN** a turn has no selected delivery or observed check
- **THEN** the reply appears once and Turn details reveals execution data on demand
- **AND** when the Host reports project changes the receipt offers View project changes without opening details
- **AND** the control owner, handoff action and queue disclosure share a row when they fit

#### Scenario: Review a confirmation in a narrow tile
- **WHEN** the owner reviews a confirmation in Chat or the cross-project inspector
- **THEN** the decision buttons wrap within the available width so that the rejection action remains visible and reachable
