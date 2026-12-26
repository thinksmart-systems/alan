## MODIFIED Requirements

### Requirement: Attribute each message independently of current control
Chat SHALL show the origin of each versioned desktop or delegated input from
the committed message. The Host SHALL override any origin claimed by a delegated
writer. Display provenance MUST NOT grant authority or change the model role.
Alan replies and ordinary prompts SHALL use regular body typography, including
during streaming. Shell commands SHALL retain monospace styling.

#### Scenario: Guidance between two external submissions
- **WHEN** an external agent submits work, the desktop user adds guidance and a queued external input runs after hand-back
- **THEN** all three prompts are right-aligned bubbles with the external attribution above each external bubble and Alan replies flow as left-aligned Markdown without a repeated byline
- **AND** this distinction survives reattachment and restoration without inferring authorship from text or current control

#### Scenario: Earlier records lack origin
- **WHEN** a user-role message lacks a recognized origin
- **THEN** Chat uses a right-aligned bubble with a neutral Input label above it without attributing it to the user or naming an external client

#### Scenario: Recognize the client without guessing
- **WHEN** an external input has a recognized client identifier
- **THEN** Chat SHALL display a small monochrome client mark and name outside that bubble
- **AND** an absent or unsupported client SHALL retain the External agent label without a mark

#### Scenario: Read a short reply in a narrow tile
- **WHEN** a turn has no selected delivery or observed check
- **THEN** the reply appears once and Turn details reveals execution data on demand
- **AND** when the Host reports project changes the receipt offers View project changes without opening details
- **AND** the control owner, handoff action and queue disclosure share a row when they fit

#### Scenario: Review a confirmation in a narrow tile
- **WHEN** the owner reviews a confirmation in Chat or the cross-project inspector
- **THEN** the decision buttons wrap within the available width so that the rejection action remains visible and reachable
