## ADDED Requirements

### Requirement: Choose a model or pool in context
Intelligence SHALL separate account setup, pool management and role bindings. The composer and roles SHALL use one searchable chooser presenting model and account together, filtering decision-only targets by role.

#### Scenario: Change one conversation
- **WHEN** a user picks a model or pool in a conversation and sends a generation request
- **THEN** the desktop carries that choice with the input, including the first message of a draft
- **AND** the Process captures the authorized callable at admission without changing saved roles, active work or other conversations

#### Scenario: Unavailable target
- **WHEN** an explicit target is unavailable or withheld
- **THEN** reject the input without silently using a different model

#### Scenario: Manage a shared pool
- **WHEN** a user creates or edits a pool
- **THEN** expose ordered candidates, strategy, explicit cross-model permission and an illustrative fallback preview without inference
- **AND** verify changes through Connection Service and prevent deletion of a bound pool
