## MODIFIED Requirements

### Requirement: Stage presents Chat, Tape checkpoints, Changes diff, and Handoff Receipts
Center Stage SHALL render clean `Chat` narrative with collapsed read-only `Action Summary` disclosures, Inline Live Process Receipt Cards, structured Handoff Receipt Cards, per-Checkpoint `Tape` rollback without a `Graph` view (Checkpoint Fork deferred pending runtime support), a separate on-demand Diff tile (`⌘D`), and exact external handoff.

#### Scenario: Chat displays clean narrative, collapsed Action Summary, and live Process Receipts
- **WHEN** Root delegates work to child Agent Processes during a turn
- **THEN** `Chat` renders clean narrative with read-only `Action Summary` blocks collapsed by default and Inline Live Process Receipt Cards that dive directly into `/agent/<pid>` on click

#### Scenario: Structured Handoff Receipt surfaces verdict, proofs, telemetry, and discreet actions
- **WHEN** Root or a Workstream completes a task
- **THEN** the receipt offers `Turn details` with observed checks, selected delivery, available telemetry and expandable commands, and offers `View project changes`, `Rewind context` and `Open ↗` only where supported

#### Scenario: Tape Checkpoints support click-to-rollback without a Graph view
- **WHEN** the user switches to `Tape` (`⌘T`)
- **THEN** each eligible checkpoint offers context rewind against the selected boot, Process and Tape revision. A stale selection or unsupported conditional rollback leaves the Tape untouched. Fork requires a supported recovery contract. There is no separate `Graph` mode

#### Scenario: Diff opens beside the conversation and Esc returns
- **WHEN** the user selects Diff on a receipt, runs `/diff`, uses Quick Open or presses `⌘D`
- **THEN** open or focus one Diff tile for the source Host's `/mnt/branch` and keep Chat and Tape as the only Agent tabs
- **AND** retain file selection per tile when switching Hosts and preserve the conversation's draft
- **AND** Esc returns to the bound Agent without closing Diff

#### Scenario: Launch a project directly into Diff
- **WHEN** a user opens a project with `--stage changes` or `ALAN_GUI_STAGE=changes`
- **THEN** the Diff tile opens for that project once its Host has a boot identity
- **AND** a failed launch does not redirect the request to a different Host

#### Scenario: Discreet external handoff targets the exact Agent Process
- **WHEN** the user invokes `Terminal ↗` or `Editor / Finder ↗`
- **THEN** `Terminal ↗` targets `alan attach` with the selected runtime, boot and concrete `/agent/<pid>` and `Editor / Finder ↗` opens the focused workspace without embedding a PTY or code editor

### Requirement: Keyboard-first Composer and zero-confirmation Mount Chips govern input and mounts
The Composer SHALL distinguish Idle and Running keyboard semantics (`Enter`, `!` `CMD` badge, `@`, `/`, `⌘Enter`/`Add to turn`, `Stop (Esc)`) and create `RO`-default, toggleable Mount Chips directly from `⌘⇧M` (`mod+shift+m`), `/mount`, or folder drag-and-drop without secondary confirmation dialogs.

#### Scenario: Idle Composer supports Enter, CMD badge, file mentions, and slash commands
- **WHEN** the focused Agent Process is idle and the user interacts with the Composer
- **THEN** `Enter` submits the prompt, typing `!` activates a visible `CMD` badge for governed command execution, `@` opens project file/context completion, and `/` opens slash command completion

#### Scenario: Running Composer separates queuing, mid-flight steering, and Stop
- **WHEN** the focused Agent Process is actively running
- **THEN** `Enter` queues the next prompt, `⌘Enter` or `Add to turn` requests mid-flight steering, and a tactile `Stop (Esc)` control cancels the active turn

#### Scenario: A turn ends before guidance is consumed
- **WHEN** the current turn completes before consuming a steering submission
- **THEN** report that the guidance failed and requires a new submission
- **AND** do not silently enqueue it as an ordinary follow-up

#### Scenario: Fuzzy mount picker and drag-and-drop create toggleable Mount Chips without confirmation
- **WHEN** the user selects a directory via `⌘⇧M` or `/mount` fuzzy picker, or drags a folder onto the Composer
- **THEN** a Mount Chip appears immediately above the input with `RO` selected by default and zero second confirmation modal
- **AND** clicking the permission badge toggles `RO` and `RW` before the Host Mount Service issues a grant. Pressing `Tab` leaves the mode unchanged
