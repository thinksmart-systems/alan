# Spec Delta

## Purpose

Defines the Alan OS Desktop UX Polish requirements for `apps/alan-gui`: P0 interaction safety nets and keyboard ergonomics, P1 spatial OS shell and Input-First slash commands, and P2 Swiss Plan 9 visual unity with progressive disclosure.

## ADDED Requirements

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
Destructive GUI actions SHALL require confirmation through a unified confirmation modal (`DialogParts`), with destructive buttons separated by at least `12px` from safe buttons and primary/icon hit targets sized at `28–32px`. Queued prompts SHALL expose a direct GUI cancel button (`✕`) alongside `/discard`, and `default_mode` SHALL persist in `GuiPrefs`.

#### Scenario: Destructive action requires confirmation modal
- **WHEN** the user clicks Uninstall on an MCP package, Unbind on a project, Close on a Blank tile with unsent draft text, or Rollback on a checkpoint
- **THEN** the unified confirmation modal opens describing the target and consequence
- **AND** the destructive action executes only after explicit confirmation

#### Scenario: Queued prompt can be cancelled directly in the GUI
- **WHEN** a prompt is queued while an agent is running
- **THEN** the composer queue bar displays a `✕` cancel button next to the queued prompt
- **AND** clicking `✕` removes the queued prompt without requiring a terminal `/discard` command

### Requirement: Optimistic user message display SHALL eliminate blank gaps on submit
Submitting a prompt from the Composer SHALL immediately render the user's message optimistically in the conversation stage until the live snapshot echoes it, without displaying raw internal admission-unconfirmed identifiers in primary message chrome.

#### Scenario: Submitted message appears immediately before snapshot echo
- **WHEN** the user submits a prompt to a live session
- **THEN** the conversation stage immediately displays the submitted user message with a subtle pending indicator
- **AND** once the snapshot contains the echoed message, the optimistic copy reconciles cleanly without duplication

### Requirement: Alan OS Spatial Shell SHALL unify chrome, adaptive tiling, pure visual Dock minimap, Settings tile, and 4-group Slash Commands
`Alan.app` SHALL present a 3-part OS shell (System Bar, horizontal Tile + Scroll workspace with single-row `38px` Acme Tag Bars, and `48px` Spatial Dock with zero-text micro-wireframe thumbnails), open Settings as a desktop tile, restrict the top Yield Bar to non-focused/background projects, and provide a 4-group `AutocompleteParts` slash command palette (Core, Workspace, Memory & Extensions, dynamic Skills) with in-place two-stage pickers.

#### Scenario: Closing a live Agent tile preserves background execution
- **WHEN** the user clicks `Close` on a live Agent tile's Acme Tag Bar
- **THEN** the tile projection unmounts immediately without confirmation and without stopping the Agent
- **AND** the running Agent remains discoverable via Quick Open, Overview, and the System Bar counter

### Requirement: Swiss Plan 9 visual tokens SHALL enforce sharp 0–2px geometry, progressive disclosure, and reactive theming
All `apps/alan-gui` surfaces SHALL use unified `0–2px` corner radii (`R_SM = 0`, `R_MD = 2`), keep internal runtime jargon out of primary chrome, prefill and focus Composer when clicking Starter Prompts, render `▲`/`▼` sort indicators on Activity Overview column headers, and update theme colors reactively without remounting the view tree.

#### Scenario: Starter Prompt prefills without blind submission
- **WHEN** the user clicks a Starter Prompt on the Project Launchpad
- **THEN** the prompt text populates the Composer draft and focuses the input without immediately sending it
