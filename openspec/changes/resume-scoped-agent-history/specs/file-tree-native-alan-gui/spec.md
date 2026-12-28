## ADDED Requirements

### Requirement: Desktop separates focus, continuation and explicit fresh start

Desktop SHALL confirm independent continuation only against matching Process
evidence. Opening a history preview or restoring a local layout SHALL NOT
submit work, start a replacement Host or silently create a fresh conversation.

#### Scenario: A mixed-version Host cannot confirm the selected recording

- **WHEN** a history selection or saved slot cannot be resumed or verified
- **THEN** the client preserves the draft, shows unavailable or unconfirmed status and offers a separate fresh start only on explicit selection

#### Scenario: The original Process is still live

- **WHEN** the selected owner is verified live and accessible
- **THEN** the client offers focus or attachment without replay or duplication
