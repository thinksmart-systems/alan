## MODIFIED Requirements

### Requirement: Keyboard-first Composer and zero-confirmation Mount Chips govern input and mounts
The Composer SHALL distinguish Idle and Running keyboard semantics (`Enter`, `!` `CMD` badge, `@`, `/`, `⌘Enter`/`Steer`, `Stop (Esc)`) and create `RO`-default, toggleable Mount Chips directly from `⌘⇧M` (`mod+shift+m`), `/mount`, or folder drag-and-drop without secondary confirmation dialogs.

#### Scenario: Idle Composer supports Enter, CMD badge, file mentions, and slash commands
- **WHEN** the focused Agent Process is idle and the user interacts with the Composer
- **THEN** `Enter` submits the prompt, typing `!` activates a visible `CMD` badge for governed command execution, `@` opens project file/context completion, and `/` opens slash command completion

#### Scenario: Running Composer separates queuing, mid-flight steering, and Stop
- **WHEN** the focused Agent Process is actively running
- **THEN** `Enter` or `Follow up` queues the next prompt, `⌘Enter` or `Steer` requests mid-flight steering, and a tactile `Stop (Esc)` control cancels the active turn

#### Scenario: A turn ends before guidance is consumed
- **WHEN** the current turn completes before consuming a steering submission
- **THEN** report that the guidance failed and requires a new submission
- **AND** do not silently enqueue it as an ordinary follow-up

#### Scenario: Fuzzy mount picker and drag-and-drop create toggleable Mount Chips without confirmation
- **WHEN** the user selects a directory via `⌘⇧M` or `/mount` fuzzy picker, or drags a folder onto the Composer
- **THEN** a Mount Chip appears immediately above the input with `RO` selected by default and zero second confirmation modal
- **AND** clicking the permission badge toggles `RO` and `RW` before the Host Mount Service issues a grant. Pressing `Tab` leaves the mode unchanged
