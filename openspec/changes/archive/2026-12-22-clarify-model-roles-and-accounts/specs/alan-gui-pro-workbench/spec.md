## MODIFIED Requirements

### Requirement: Choose a model by task
Settings SHALL show the effective configured target for each named role alongside its account or pool and describe when changes apply.

#### Scenario: Find a decision model
- **WHEN** a user searches Quick Open for Jev, decision model, deliberation, System 1 or System 2
- **THEN** they can reach the accounts and models page and see New chats, System 1 and System 2 with help explaining each numbered role

#### Scenario: Connect Jev
- **WHEN** the user enters a TypeSafe Jev API key
- **THEN** send it to the CLI credential owner through stdin, never in arguments, and leave all roles unchanged
- **AND** offer Jev for decisions only and distinguish a saved credential from a verified inference

#### Scenario: Change one binding
- **WHEN** the user explicitly saves a target
- **THEN** confirm the selected role by reading its saved binding and preserve the other roles and running conversations

#### Scenario: Find the account in use
- **WHEN** the user checks which account a role uses
- **THEN** show direct assignments on saved accounts and separate adding an account from changing a model
- **AND** show configured pools when choosing a target without dumping CLI records on the settings page
