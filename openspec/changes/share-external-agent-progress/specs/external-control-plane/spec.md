## ADDED Requirements

### Requirement: Shared client setup
The desktop and its headless setup command SHALL use the same native MCP configuration and shared skill, back up changed user files and preserve unrelated entries. Setup SHALL NOT grant directory access, enable remote access or invoke a model.

#### Scenario: Two configured clients
- **WHEN** setup runs twice against compatible client configuration files
- **THEN** both select the installed CLI with the single argument `mcp-serve` and the second run makes no changes

#### Scenario: Existing custom server
- **WHEN** either client has a conflicting Alan server
- **THEN** combined setup reports the conflict before writing either configuration

### Requirement: External milestone projection
A delegated automation connection SHALL be able to replace its own live status with `alan_control` verb `progress` and `args.text`. AgentFS SHALL restrict `progress-v1` to a current writable control descriptor for that connection. Progress SHALL NOT enter the model queue, transcript or tape.

#### Scenario: Active connection reports a milestone
- **WHEN** the current delegate writes a nonblank line of at most 240 characters without control characters at offset zero
- **THEN** the activity projection exposes the external text and delegation revision, the tool confirms readback, and desktop and iOS can display it without changing turn state

#### Scenario: Handoff or disconnect
- **WHEN** a connection ends, a human takes over or a stale descriptor attempts another update
- **THEN** the old status is absent, a stale write fails, and clients ignore progress with a mismatched revision

#### Scenario: Durable record
- **WHEN** an external operator completes a stage or encounters a blocker
- **THEN** the shared skill directs it to write and verify a sanitized milestone in the workstation Memory Store even when live progress is unavailable
