## ADDED Requirements

### Requirement: Choose a model by task
Settings SHALL show the effective configured target for each named role alongside its account or pool and describe when changes apply.

#### Scenario: Find a decision model
- **WHEN** a user searches Quick Open for Jev or decision model
- **THEN** they can reach the accounts and models page and see the Decision model separately from chat and deliberation

#### Scenario: Connect Jev
- **WHEN** the user enters a TypeSafe Jev API key
- **THEN** send it to the CLI credential owner through stdin, never in arguments, and leave all roles unchanged
- **AND** offer Jev for decisions only and distinguish a saved credential from a verified inference

#### Scenario: Change one binding
- **WHEN** the user explicitly saves a target
- **THEN** confirm the selected role by reading its saved binding and preserve the other roles and running conversations
