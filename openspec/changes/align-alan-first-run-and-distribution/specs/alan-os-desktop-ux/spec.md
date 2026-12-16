## ADDED Requirements

### Requirement: A first task starts in an ordinary draft

Without an explicit launch destination or remembered project the desktop SHALL open an editable draft without starting a Host. Choosing a project or opening provider setup SHALL preserve the text and SHALL NOT send it. Explicit commands SHALL use the command typography and existing command override without a model prerequisite.

#### Scenario: Cancel setup

- **WHEN** a person enters a task and cancels connection or project selection
- **THEN** the original draft remains available and no input has been submitted

#### Scenario: First local command

- **WHEN** a person submits a command beginning with `!` with no project and no configured model
- **THEN** Alan targets a temporary working directory and submits the command once to that instance's Root

#### Scenario: Return to existing work

- **WHEN** the user launches against a specific runtime or project
- **THEN** the requested view opens without a second onboarding window
