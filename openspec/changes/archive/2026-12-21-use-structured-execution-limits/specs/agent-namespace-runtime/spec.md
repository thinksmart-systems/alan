## ADDED Requirements

### Requirement: Identical call limit is opt-in

The Engine SHALL allow repeated Tool requests within task budgets and authority by default. A positive configured tool_repeat_limit SHALL bound consecutive identical requests.

#### Scenario: Polling a changing file
- **WHEN** the model requests five reads of the same path with no explicit repeat limit
- **THEN** the fifth read can observe the current content

#### Scenario: Operator sets a limit
- **WHEN** the configured limit is two and a third identical consecutive call arrives
- **THEN** the repeat guard stops the third call before execution
