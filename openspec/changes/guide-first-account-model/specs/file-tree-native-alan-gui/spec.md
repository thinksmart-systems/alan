## ADDED Requirements

### Requirement: Welcome is a standalone desktop app
The first ordinary GUI launch on a new installation SHALL open a single Welcome tile with its own identity, free of the Agent composer, Chat and Tape. A restored session, explicit launch target or existing GUI preferences SHALL take precedence. Welcome SHALL be available on demand from the Alan menu.

#### Scenario: Close Welcome without an account
- **GIVEN** no default is configured, Welcome offers account options without a separate skip button
- **WHEN** the user closes Welcome
- **THEN** Alan presents a regular Agent draft with local commands available and does not automatically reopen Welcome on subsequent ordinary starts

#### Scenario: Return to a draft
- **WHEN** Welcome is opened from a draft and closed again
- **THEN** the original tile and unsent text survive and no turn is submitted

### Requirement: Account-scoped model discovery
Welcome SHALL offer ChatGPT and OpenRouter browser sign-in and link to other account settings. Browser setup SHALL obtain a fresh catalog for the chosen account and require explicit confirmation before writing a new default. Reading a catalog MUST NOT generate a model turn.

#### Scenario: Confirm a model from the signed-in account
- **WHEN** the chosen account returns a nonempty catalog
- **THEN** Welcome offers models from that account and supported reasoning choices
- **AND** confirming a model sets the default role for new chats without sending the draft

#### Scenario: Cancel or fail discovery
- **WHEN** browser sign-in is canceled or the catalog fails or is empty
- **THEN** the user can retry or return without losing the draft or replacing the previous default

#### Scenario: Refresh an existing choice
- **WHEN** an already configured user requests the current options in Welcome
- **THEN** supported accounts fetch their current options and newly available models do not silently replace the default
