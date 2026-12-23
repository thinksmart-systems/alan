## ADDED Requirements

### Requirement: Desktop controls SHALL reflect the current draft and viewport
The Composer SHALL present one primary action and keep interruption accessible. The Dock SHALL be the sole horizontal scroll indicator for the desktop.

#### Scenario: Track the visible desktop
- **WHEN** one window or a pair fits in the workspace
- **THEN** the Dock viewport outline spans the entire track
- **AND** adding a window beyond the viewport shortens the outline and scrolling moves it in proportion to the visible range
- **AND** the Dock provides the sole horizontal scroll indicator while the desktop accepts trackpad scrolling

#### Scenario: Stop an Agent without competing send controls
- **WHEN** an Agent is running and the Composer contains only whitespace or is empty
- **THEN** the only turn action in the toolbar is Stop
- **AND** typing a message moves Stop to the chevron menu alongside Steer
- **AND** after the draft clears, Stop replaces the chevron without overlapping the previous send arrow

#### Scenario: Send while an Agent is running
- **WHEN** the user types a message during a running turn
- **THEN** the main send button queues a follow-up and the chevron reveals a one-time Steer action with its shortcut and explanation
- **AND** Return defaults to Follow up, Command-Return to Steer and Shift-Return to a new line
- **AND** General keyboard shortcuts can swap the two send shortcuts without changing the buttons or idle submission
