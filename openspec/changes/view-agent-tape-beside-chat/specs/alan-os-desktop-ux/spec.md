## ADDED Requirements

### Requirement: Inspect the source Tape alongside Chat

The desktop SHALL open a read-only timeline next to the referring Tile in the
same scroll surface. Each source boot and Agent path SHALL have at most one
such Tile. The timeline SHALL share the existing Agent observation feed.

#### Scenario: Review with unsent work

- **WHEN** the operator opens Tape for a live Agent beside Chat
- **THEN** the Tile follows the source Agent's Tape and leaves the active chat draft intact
- **AND** the operator can inspect retained history and return without submitting, rewinding or opening another window

#### Scenario: Concurrent readers

- **WHEN** an operator reopens the same Tape or focuses a different Agent
- **THEN** the source remains pinned and the same Tile and reading state are reused
- **AND** a missing source cannot substitute another Agent's content

#### Scenario: Losing and recovering the source

- **WHEN** a Host disconnects after the Tile has displayed a timeline
- **THEN** the last successful observation remains readable with an offline indication
- **AND** live navigation waits for a successful observation of the same boot and Agent
