# alan-gui-workbench-ux Specification

## Purpose

Covers scoped work, keyboard input and evidence on the continuous desktop.

## Requirements

### Requirement: Lazy project entry and explicit attachment
A project selection SHALL make the project Root accessible without a Wake step. A first submission MAY launch its Host. A terminal remains externally owned.

#### Scenario: More than one instance is available
- **WHEN** the user selects a project with multiple live instances
- **THEN** preserve explicit binding or disambiguate by boot, never silently choose the first directory match
- **AND** keep temporary chats without a project separate from the persistent project Ledger

### Requirement: Global Needs You Yield bar separates blocking decisions from Inbox
`Alan.app` SHALL render a global blocking `Needs You` Yield bar in system chrome for cross-project human approvals and escalations, keeping non-blocking Cron Inbox digests out of the blocking bar.

#### Scenario: Yield bar cycles across projects and supports inline triage
- **WHEN** one or more attached projects have pending human approval or Yield requests
- **THEN** the Yield bar shows `[1/N]` cycling controls (`⌘J`), inline `Approve` and `Deny` actions, expandable inline `Inspect`, and `Jump ↗` to focus the requesting project and Process

#### Scenario: Cron Inbox digests remain non-blocking in project navigation
- **WHEN** an autonomous Cron run produces an informational digest without requiring human intervention
- **THEN** the digest increments the quiet unread indicator in Quick Open for that project and surfaces in the Root Inbox summary and the Inspector `Context` tab without triggering the blocking `Needs You` bar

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

### Requirement: Receipts preserve delivery provenance

The desktop SHALL separate turn completion, selected candidate, verified work and applied delivery. It SHALL use domain evidence for the actual target and revision.

#### Scenario: Selected A conflicts while B passed
- **WHEN** branches expose independent checks and BranchFS delivery states
- **THEN** show only A's checks on A and distinguish prepared, applying, applied, conflict, recovery_required and unknown
- **AND** label usage by turn or session, distinguish effective isolation from mount access and never infer success from base or missing data

#### Scenario: Command completion has limited scope
- **WHEN** a local command, failed action or recovered action appears on the Tape
- **THEN** preserve its actual outcome and distinguish it from a check for the selected branch
- **AND** never award proof from a display title, earlier submission or successful input admission alone

#### Scenario: Inspect interrupted work
- **WHEN** a retained workspace needs recovery
- **THEN** inspection preserves its evidence without retrying or deleting it
- **AND** any sync requires explicit authorization for the fixed change and fresh conflict checks, independently of conversational rollback

### Requirement: Keyboard-first Composer and zero-confirmation Mount Chips govern input and mounts
The Composer SHALL distinguish Idle and Running keyboard semantics (`Enter`, `!` `CMD` badge, `@`, `/`, `⌘Enter`/`Queue`, `Stop (Esc)`) and create `RO`-default, toggleable Mount Chips directly from `⌘⇧M` (`mod+shift+m`), `/mount`, or folder drag-and-drop without secondary confirmation dialogs.

#### Scenario: Idle Composer supports Enter, CMD badge, file mentions, and slash commands
- **WHEN** the focused Agent Process is idle and the user interacts with the Composer
- **THEN** `Enter` submits the prompt, typing `!` activates a visible `CMD` badge for governed command execution, `@` opens project file/context completion, and `/` opens slash command completion

#### Scenario: Running Composer separates queuing, mid-flight steering, and Stop
- **WHEN** the focused Agent Process is actively running
- **THEN** by default `Enter` and the send arrow guide the running turn, `⌘Enter` or `Queue` queues the next prompt, and a tactile `Stop (Esc)` control cancels the active turn

#### Scenario: A turn ends before guidance is consumed
- **WHEN** the current turn completes before consuming a steering submission
- **THEN** report that the guidance failed and requires a new submission
- **AND** do not silently enqueue it as an ordinary follow-up

#### Scenario: Fuzzy mount picker and drag-and-drop create toggleable Mount Chips without confirmation
- **WHEN** the user selects a directory via `⌘⇧M` or `/mount` fuzzy picker, or drags a folder onto the Composer
- **THEN** a Mount Chip appears immediately above the input with `RO` selected by default and zero second confirmation modal
- **AND** clicking the permission badge toggles `RO` and `RW` before the Host Mount Service issues a grant. Pressing `Tab` leaves the mode unchanged

#### Scenario: Find a file among similar project names
- **WHEN** the user types an `@` query at the end of a draft
- **THEN** rank exact paths and basenames before prefix and substring matches within the bounded scan, before limiting the list to six
- **AND** distinguish files, folders, workstreams and mount access, without traversing directory symlinks

#### Scenario: Complete a reference without sending
- **WHEN** the Composer has focus and mention suggestions are visible
- **THEN** Up and Down change the highlighted result, Tab or a click inserts the chosen reference, and Escape dismisses without changing the draft
- **AND** completion preserves preceding text, never submits, grants access or changes a mount, and leaves Send and Queue semantics intact

### Requirement: Continue work without implicit delivery
The desktop SHALL preserve the destination of a draft or reference and require the user to send it.

#### Scenario: A local Steer missed the turn
- **WHEN** the Host confirms the specific Steer arrived too late or had no active generation
- **THEN** offer the original text in that Agent's saved drafts with a preview and an explicit restore action
- **AND** preserve a newer draft and its mounts, never submit again automatically, and never infer non-delivery from queue disappearance, a failed shared turn or a lost acknowledgement

#### Scenario: Return to a conversation
- **WHEN** Quick Open offers live work and history
- **THEN** distinguish returning to a live window from browsing or resuming saved work without launching a duplicate Agent

#### Scenario: Follow a result to its source
- **WHEN** a shell result reports an explicit mounted file location
- **THEN** offer to inspect it in the source Host's Namespace, retaining the on-demand Diff for changes
- **AND** show the selected file and line range when choosing an Ask Alan destination and recheck access before inserting the reference

### Requirement: Inspect work by admitted input
The desktop SHALL link committed Chat messages to the corresponding unfiltered Tape record within the same Process and Agent. It SHALL display matched action receipts with their input, keep other receipts independently inspectable and preserve the original results.

#### Scenario: Duplicate input text
- **WHEN** a reader follows the second of two identical inputs
- **THEN** the Tape reveals that record and provides a return to that message without submitting anything

#### Scenario: Unassigned action
- **WHEN** the event stream does not associate a receipt with an admitted input
- **THEN** the receipt remains visible without a fabricated input, frame or rollback target

#### Scenario: Reader returns
- **WHEN** the reader inspects another Agent and returns
- **THEN** the initial Agent retains its Tape selection, filter and reading position separately from Chat

### Requirement: Retained history beyond live previews
The desktop SHALL make earlier retained Tape records, messages and action receipts browsable and searchable through the same scoped Session independently of live preview budgets. It SHALL distinguish a captured range from new work, absent matches and unavailable sources.

#### Scenario: A reader follows work beyond the live window
- **WHEN** a reader opens history after more than 200 messages, 200 frames and 40 receipts
- **THEN** bounded pages can reach the first retained message and receipt without retargeting the composer or materializing the full transcript in the view

#### Scenario: Find an older result
- **WHEN** the reader searches for text outside the visible range
- **THEN** records from earlier ranges can match and carry a source offset or receipt ID, and a previously pinned excerpt is preserved for explicit comparison

### Requirement: Follow work across executions
The Tape SHALL show explicitly attributed project dispatches separately from scheduled run summaries and current liveness. The desktop SHALL validate an assignment against the Root action and child run before linking it to a Chat input. It SHALL reuse the existing Workstream eligibility checks for continuation.

#### Scenario: A later execution uses the same title
- **WHEN** multiple dispatches share a stream, role or Process number
- **THEN** each run preserves its own run identifier and only a verified current child can be opened as live

#### Scenario: Review without sending
- **WHEN** a reader checks a previous result or eligible checkpoint
- **THEN** the recorded source and continuation choices remain distinct, and a new task requires explicit submission against a current eligible revision

### Requirement: Inspect a selected record without implicit recovery
The desktop SHALL show one selected Tape detail inline or alongside its list based on actual tile width. It SHALL distinguish related submissions by recorded identity, and require a revision-bound preview and confirmation for checkpoint rollback.

#### Scenario: Follow steering inputs
- **WHEN** a report identifies multiple admitted submissions
- **THEN** each uniquely matching earlier input in the loaded records can be visited in order and ambiguous or absent IDs are not linked

#### Scenario: Review an old checkpoint
- **WHEN** a reader opens the checkpoint
- **THEN** the preview identifies remaining inputs affected by conversation rollback, explains that files and external actions stay unchanged, and no stale confirmation can dispatch

### Requirement: Independent Tape inspection
The desktop SHALL offer read-only inspection of an identified Agent from Monitor without choosing a new sender or changing the active draft. It SHALL keep captured evidence distinct from live activity.

#### Scenario: Inspect a child
- **WHEN** a reader opens another Agent's records from Monitor
- **THEN** a separate tile reads the concrete Agent under its observed boot and reveals itself without submitting, rewinding or retargeting the editor

#### Scenario: Compare captures
- **WHEN** a reader pins a record and selects another
- **THEN** both excerpts preserve their origin and ordering within the capture and can be reviewed before attaching to the original draft

#### Scenario: Destination changed
- **WHEN** that draft or its destination changes before attachment
- **THEN** the operation leaves all drafts and attachments untouched and requests another review
