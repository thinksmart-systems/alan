## ADDED Requirements

### Requirement: Live Agent tiles independent of focus

Every open Agent tile SHALL retain its own observed conversation, streaming text and state across keyboard focus changes. A focus change alone SHALL NOT initiate a Host attachment, replace the conversation with a peer summary, or present a connection transition.

#### Scenario: Concurrent observation

- **WHEN** two open tiles refer to different Agents on one live Host and the reader alternates between them
- **THEN** their subscriptions survive, including while outside the viewport, and an additional view of the same Agent shares its subscription
- **AND** closing the last background view releases its observers and late observations cannot populate another view

#### Scenario: Input remains scoped

- **WHEN** the user selects a tile for which a fresh control snapshot is pending
- **THEN** its own observed display stays available without authorizing writes from cached evidence or another Agent

#### Scenario: Empty conversations

- **WHEN** the user alternates between an empty session and a new draft
- **THEN** the layout of the empty conversation and composer remains consistent and draft-only actions do not change the session identity
