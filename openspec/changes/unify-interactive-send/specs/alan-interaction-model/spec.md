## ADDED Requirements

### Requirement: Interactive Send follows the addressed turn
Interactive clients SHALL guide the selected running Alan turn on ordinary
Send and use follow-up scheduling when idle or paused. Clients SHALL keep
queue selection, explicit commands, request answers, and Stop distinct.
Guidance SHALL leave the external client's authorization unchanged.

#### Scenario: Change course on work started by an external client
- **WHEN** a user sends a message to a running Alan Agent started through an authorized external client
- **THEN** the message addresses that Agent as steering input without pausing its queue or changing client access
- **AND** a client progress report alone cannot establish that an Alan turn is running or that the external client received a command

#### Scenario: Request later work in the terminal
- **WHEN** a terminal user presses Enter with a regular message during a running turn
- **THEN** the message guides that turn and Tab explicitly queues a follow-up instead when no completion or pending request consumes the key
- **AND** idle Enter starts work, explicit commands keep ordered execution, and pending decisions remain scoped to their request

#### Scenario: The target turn ends before accepting guidance
- **WHEN** the Host reports the guidance was too late
- **THEN** the client reports non-delivery and does not silently resubmit it as new work
- **AND** loss of an acknowledgement alone never proves non-delivery or triggers replay
