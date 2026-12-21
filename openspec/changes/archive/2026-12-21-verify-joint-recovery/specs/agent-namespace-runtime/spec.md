## ADDED Requirements

### Requirement: Preserve bounded corrections across oversized diagnostic inputs

The Engine SHALL retain complete short user corrections that fit the
history budget even when a later diagnostic turn exceeds it. The history
SHALL remain contextual and SHALL NOT provide authority to execute.

#### Scenario: A user defers work and supplies a large log
- **WHEN** a user requests a change, postpones it and then supplies an oversized diagnostic input before compaction
- **THEN** the next generation retains the fitting correction in chronological context even if the summary omitted it
- **AND** no truncated diagnostic instruction or Tool result becomes a user turn
