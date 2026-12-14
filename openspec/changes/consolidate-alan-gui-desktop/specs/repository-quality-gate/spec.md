## MODIFIED Requirements

### Requirement: Rust source debt ratchets downward
New Rust source files under `crates/` and `apps/alan-gui/` SHALL contain no more than 1,000 lines.
Existing files above that ceiling MUST have exact checked-in maximums, MUST NOT
grow, and MUST lower or remove their maximum whenever they shrink.

Line count is an AI-navigability and review ceiling. It MUST NOT be treated as
proof of module depth or as permission for cosmetic file splitting.

#### Scenario: New Rust file exceeds the ceiling
- **WHEN** a new Rust source file contains more than 1,000 lines
- **THEN** the quality gate fails

#### Scenario: Oversized existing file grows
- **WHEN** a baseline-listed Rust source file exceeds its recorded maximum
- **THEN** the quality gate fails

#### Scenario: Oversized existing file shrinks
- **WHEN** a baseline-listed Rust source file becomes shorter
- **THEN** the same change lowers its recorded maximum or removes the entry when
  the file reaches 1,000 lines or fewer
- **AND** later growth back to the old size fails

#### Scenario: Source and debt ledger grow together
- **WHEN** an existing oversized Rust file and its recorded maximum are both
  increased in one change
- **THEN** comparison with the pre-change ledger reports the debt growth
- **AND** the quality gate fails

#### Scenario: New source-size debt is added
- **WHEN** a file that was not in the pre-change ledger grows beyond 1,000 lines
  and is added to the current ledger
- **THEN** the new debt entry is rejected
- **AND** the quality gate fails

#### Scenario: Change an existing oversized GUI source
- **WHEN** a contributor modifies a GUI Rust source starting at 1,500 or more lines
- **THEN** its line count must decrease and the recorded maximum must follow
- **AND** adopting the GUI inventory cannot authorize new debt or raise an existing limit
