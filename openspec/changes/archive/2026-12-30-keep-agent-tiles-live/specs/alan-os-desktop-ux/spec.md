## ADDED Requirements

### Requirement: Live Agent tiles independent of focus

Every open Agent tile SHALL retain its own observed conversation, streaming text and state across keyboard focus changes. A focus change alone SHALL NOT initiate a Host attachment, replace the conversation with a peer summary, or present a connection transition.

#### Scenario: Concurrent observation

- **WHEN** two open tiles refer to different Agents on one live Host and the reader alternates between them
- **THEN** their subscriptions survive, including while outside the viewport, and opening the same Agent again reveals its existing editable tile
- **AND** closing the last background view releases its observers and late observations cannot populate another view

#### Scenario: Input remains scoped

- **WHEN** the user selects a tile for which a fresh control snapshot is pending
- **THEN** its own observed display stays available without authorizing writes from cached evidence or another Agent

#### Scenario: Empty conversations

- **WHEN** the user alternates between an empty session and a new draft
- **THEN** the layout of the empty conversation and composer remains consistent and draft-only actions do not change the session identity

#### Scenario: A launch resolves to an existing editor

- **WHEN** a draft, restored view or Root alias resolves to a process that already has an editable tile on that Host
- **THEN** the desktop retains one editable tile for that process and preserves the active tile and its unsent work
- **AND** a read-only Tape or an Agent on another Host with the same process number remains independent

#### Scenario: Editing across a focus handoff

- **WHEN** keyboard ownership moves between Agents or unbound tiles
- **THEN** each Host and Agent pair or unbound tile retains its own text, references and mounts in place
- **AND** an event from a previous editor cannot submit another draft, and pending control evidence never disables local typing
- **AND** a failed launch retains the unbound tile’s mounts for retry and a late failure cannot overwrite a newer draft
