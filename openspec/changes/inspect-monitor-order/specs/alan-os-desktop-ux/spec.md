## ADDED Requirements

### Requirement: Monitor explains the observed order of two Agents

The Monitor SHALL support a read-only comparison of two displayed Agents.
It SHALL show the inputs in sort precedence, the first deciding key or
stable tie, the built-in rule revision, build provenance or its absence,
and the limit of external outcome evidence. It SHALL preserve the active
Agent, user draft, pending decisions and live ordering.

#### Scenario: Select the later row first

- **WHEN** a user selects two rows in reverse order
- **THEN** the comparison follows the rendered order and identifies the first difference in state rank ascending, pending count descending, instance label ascending and Agent path ascending
- **AND** equal keys retain input order even across different boots
- **AND** no pending count is interpreted as evidence of an external outcome

#### Scenario: Refresh or reconnect during inspection

- **WHEN** a captured input changes or a selected Agent disappears or is replaced on another boot
- **THEN** the captured facts remain visible as a snapshot and the discrepancy is explicit
- **AND** a comparison cannot silently substitute another row with the same path

#### Scenario: Leave the comparison

- **WHEN** the user dismisses inspection
- **THEN** the Monitor stays available without visiting an Agent, dispatching a command or answering a request
