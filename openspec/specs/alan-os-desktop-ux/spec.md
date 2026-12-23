# alan-os-desktop-ux Specification

## Purpose

Defines the Alan OS Desktop UX requirements for `apps/alan-gui`: P0 interaction safety nets and keyboard ergonomics, P1 spatial OS shell and Input-First slash commands, and P2 Swiss Plan 9 visual unity with progressive disclosure.

## Requirements

### Requirement: Composer popovers and mount controls SHALL obey LIFO Escape and non-hijacked keyboard semantics
`Alan.app` SHALL NOT bind global `Tab` to toggle mount chip RO/RW access. Composer `/` and `@` completion popovers SHALL register on `AgentLayerStack` so pressing `Esc` dismisses the active popover without interrupting a running agent.

#### Scenario: Escape dismisses composer completion without interrupting a running agent
- **WHEN** an agent is actively running and the composer `/` or `@` completion popover is open
- **THEN** pressing `Esc` closes the completion popover
- **AND** the running agent is not interrupted until `Esc` is pressed with no open overlay or popover

#### Scenario: Tab does not mutate mount chip permissions
- **WHEN** a host mount chip is attached in the composer and the user presses `Tab`
- **THEN** the mount chip's RO/RW access mode remains unchanged
- **AND** clicking the mount chip's explicit permission badge toggles RO/RW access

### Requirement: Quick Open, Mount Picker, Blank, and Delegation views SHALL support complete keyboard navigation and non-blocking scanning
Command Palette and Host Mount Picker SHALL track the highlighted candidate across `ArrowUp`, `ArrowDown`, `Home`, and `End` keys, and pressing `Enter` SHALL invoke the highlighted candidate. Blank and Delegation views SHALL submit on `Enter` / `⌘Enter`. Host directory scanning for `@` mentions and Mount Picker SHALL execute off the UI thread.

#### Scenario: Arrow keys select and Enter executes a non-first command in Quick Open
- **WHEN** the user opens Command Palette, presses `ArrowDown` to highlight the second item, and presses `Enter`
- **THEN** the highlighted second item is executed rather than item `0`

#### Scenario: Blank view submits draft on keyboard shortcut
- **WHEN** a Blank view is active with non-empty draft text and the user presses `⌘Enter` (or `Enter` in single-line submit mode)
- **THEN** the draft is submitted to the bound environment without requiring a mouse click

### Requirement: Destructive actions, queued prompts, and preferences SHALL enforce explicit safety nets and persistence
Destructive GUI actions SHALL require confirmation through a unified confirmation modal (`DialogParts`), with destructive buttons separated by at least `12px` from safe buttons and primary/icon hit targets sized at `28–32px`. Discarding queued work SHALL require confirmation for the entire paused queue alongside `/discard`, and `default_mode` SHALL persist in `GuiPrefs`.

#### Scenario: Destructive action requires confirmation modal
- **WHEN** the user clicks Uninstall on an MCP package, Unbind on a project, Close on a Blank tile with unsent draft text, or Rollback on a checkpoint
- **THEN** the unified confirmation modal opens describing the target and consequence
- **AND** the destructive action executes only after explicit confirmation

#### Scenario: Review the paused queue after takeover
- **WHEN** a user takes control while the current turn runs
- **THEN** show the owner beside the hand-back action and distinguish the running turn from paused work
- **AND** keep submission identifiers in expandable details and distinguish guidance from waiting prompts when known
- **AND** only offer queue resumption or whole-queue discard once the active turn settles on a live, paused queue
- **AND** reject confirmation after the selected Agent or queue revision changes

### Requirement: Optimistic user message display SHALL eliminate blank gaps on submit
Submitting a prompt from the Composer SHALL immediately render the user's message optimistically in the conversation stage until the live snapshot echoes it, without displaying raw internal admission-unconfirmed identifiers in primary message chrome.

#### Scenario: Submitted message appears immediately before snapshot echo
- **WHEN** the user submits a prompt to a live session
- **THEN** the conversation stage immediately displays the submitted user message with a subtle pending indicator
- **AND** once the snapshot contains the echoed message, the optimistic copy reconciles cleanly without duplication

### Requirement: Alan OS Spatial Shell SHALL unify chrome, adaptive tiling, pure visual Dock minimap, Settings tile, and 4-group Slash Commands
`Alan.app` SHALL present a 3-part OS shell (System Bar, horizontal Tile + Scroll workspace with single-row 33 pt title bars (29 pt compact), and 40 pt Spatial Dock with zero-text micro-wireframe thumbnails), open Settings as a desktop tile, summarize attached Agents in the System Bar, and provide a 4-group `AutocompleteParts` slash command palette (Core, Workspace, Memory & Extensions, dynamic Skills) with in-place two-stage pickers.

#### Scenario: Closing a live Agent tile preserves background execution
- **WHEN** the user clicks `Close` on a live Agent tile's title bar
- **THEN** the tile projection unmounts immediately without confirmation and without stopping the Agent
- **AND** the running Agent remains discoverable via Quick Open and Agents Monitor

#### Scenario: Focus a conversation on a scrolling desktop

- **WHEN** the first, second and third windows open at default widths
- **THEN** the first fills the workspace, two share it equally when both tags fit, and the third scrolls into view without squeezing the others
- **AND** Fill and Fit preserve the window order and restore the previous width
- **AND** background conversations retain their own text and draft previews without a second editable composer
- **AND** the System Bar prioritizes Agents needing a decision and shows concurrent decision and running counts in one control, counting each Agent once across views

#### Scenario: A background Agent needs a decision
- **WHEN** a background request appears
- **THEN** its notification floats under Agents Monitor without resizing windows or moving the Dock
- **AND** dismissing the notification leaves the decision pending and the monitor count visible

#### Scenario: Controls change during handoff
- **WHEN** the single-row tag needs more space than the default or dragged width
- **THEN** the tile grows to fit the controls and the desktop scrolls to reveal the active tile
- **AND** the Dock tracks the actual widths and the tile returns to its preferred width when space permits

### Requirement: Desktop surfaces SHALL distinguish the shared workspace, windows and controls
All `apps/alan-gui` surfaces SHALL use a single inset desktop with separate flat windows, rounded controls and a centered Alan menu, keep internal runtime jargon out of primary chrome, prefill and focus Composer when clicking Starter Prompts, and update theme colors reactively without remounting the view tree.

#### Scenario: Starter Prompt prefills without blind submission
- **WHEN** the user clicks a Starter Prompt on the Project Launchpad
- **THEN** the prompt text populates the Composer draft and focuses the input without immediately sending it

#### Scenario: Change the workspace while editing
- **WHEN** the user opens Settings from the system bar or ⌘,
- **THEN** the desktop reveals the same Settings tile and General offers Look & Feel
- **AND** frame color, gap, density and title control choices persist locally without losing the draft or reordering existing windows

### Requirement: A first task starts in an ordinary draft

On an ordinary launch without a restored target, the desktop SHALL open an editable draft after first-run Welcome is closed or completed. Subsequent ordinary launches SHALL go directly to the draft. Opening the draft SHALL NOT start a Host. Choosing a project or opening provider setup SHALL preserve the text and SHALL NOT send it. Explicit commands SHALL use the command typography and existing command override without a model prerequisite.

#### Scenario: Start daily work without a sample task

- **WHEN** the desktop presents a new draft
- **THEN** actions above the composer offer project selection, local command entry and setup instructions for external agents without submitting text or granting access
- **AND** a draft attached to a live instance offers its session history in place of project selection in that list

#### Scenario: Start a separate conversation in the same window tile

- **WHEN** a user presses ⌘N in a project and submits a first task
- **THEN** the new draft SHALL keep the project and start a fresh conversation in its own tile, without sending to the previous Agent or copying messages, extra grants or drafts
- **AND** finishing startup in the background SHALL NOT move focus back to the initiating tile
- **AND** choosing a folder for a new chat SHALL NOT require selecting an existing conversation

#### Scenario: Start without the current project

- **WHEN** a user presses ⇧⌘N, or uses ⌘N without a project
- **THEN** the same draft SHALL open without a project, disclose temporary scope and start no Host until submission
- **AND** the first submission SHALL stay in the same tile

#### Scenario: Type a command or follow up during a run

- **WHEN** the user types a leading `!` in a draft or a live conversation
- **THEN** monospace input and a Shell label identify local execution and the square submit control stays in place
- **WHEN** a turn is running
- **THEN** Stop remains available and typing a follow-up exposes Follow up (↩) and Steer (⌘↩) beside the draft

#### Scenario: Cancel setup

- **WHEN** a person enters a task and cancels connection or project selection
- **THEN** the original draft remains available and no input has been submitted

#### Scenario: Identify the next model without exposing profile IDs

- **WHEN** the user composes a message in a new draft or a live Agent
- **THEN** show the configured default model in the draft and the target Process's next model in live Chat, with reasoning effort only when known
- **AND** keep connection identifiers in Settings, show a neutral label for an unresolved choice and retain Shell for commands

#### Scenario: Understand approvals before a first send
- **WHEN** the user opens approvals from the composer
- **THEN** the menu describes Ask, Smart and Trusted as defaults for new chats
- **AND** an existing chat retains its actual approval mode and distinguishes unsandboxed host access from Trusted

#### Scenario: Read measured usage
- **WHEN** a turn reports cached input or timed output
- **THEN** the footer shows the share of input tokens served from cache or average output tokens per second when each can be computed
- **AND** unknown measurements are omitted and narrow layouts may compact totals

#### Scenario: First local command

- **WHEN** a person submits a command beginning with `!` with no project and no configured model
- **THEN** Alan targets a temporary working directory and submits the command once to that instance's Root

#### Scenario: Return to existing work

- **WHEN** the user launches against a specific runtime or project
- **THEN** the requested view opens without a second onboarding window

### Requirement: Quick Open groups destinations before commands

Quick Open SHALL group pending decisions, running work and other windows, projects and session history ahead of creation, file, terminal, view and system commands. Empty headings SHALL be omitted. Section labels SHALL be presentation only. Quick Open and the SDK SHALL retain the same ordering for shared choices, including the existing restrictions on guarded commands.

#### Scenario: Switch from the keyboard

- **WHEN** a user opens Quick Open with an empty query
- **THEN** the active tile is omitted from window switches, hidden windows remain reachable, and Down moves from the final choice of one group to the first choice of the next
- **AND** typing a query keeps matching groups in order and Enter invokes the highlighted result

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
