## ADDED Requirements

### Requirement: Independent sessions select memory independently of Root

The Host SHALL select the exact bound project for a durable local session using its validated working grant, primary project mount or local one-shot directory. It SHALL replace the process memory mount and runtime backing together. A directory selector SHALL confer no filesystem grant or Root ledger access. An attached one-shot task SHALL retain its selected PID through completion.

#### Scenario: Local project switch
- **WHEN** a Host bound to A opens independent sessions for A, B and A
- **THEN** each process reads only its selected memory and Root stays on A
- **AND** the open response carries the selected project key so clients can distinguish a later binding at the same path

#### Scenario: No durable local selection
- **WHEN** the session is ephemeral, externally triggered or has no verified project
- **THEN** it receives private volatile memory without durable backing or a project key in its open response

#### Scenario: Automation attaches to a scoped process
- **WHEN** a client attaches as automation to an independent PID
- **THEN** it can inspect at most that process's memory read-only and cannot inherit the operator's multi-domain view

#### Scenario: Project binding or working directory changes
- **WHEN** an old recording has the same mounts but lacks the selected directory and current binding in its history fingerprint
- **THEN** the Host refuses continuation and leaves the original recording untouched
