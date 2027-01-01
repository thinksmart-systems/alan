## MODIFIED Requirements

### Requirement: Alan OS Spatial Shell SHALL unify chrome, adaptive tiling, pure visual Dock minimap, Settings tile, and 4-group Slash Commands
`Alan.app` SHALL present a 3-part OS shell (a three-zone 40 pt System Bar with Machine Switcher, centered `Alan` Dynamic Island, and right safety/utility zone; horizontal Tile + Scroll workspace with 33 pt / 29 pt single-row title bars; and a 40 pt scope-filtered zero-text Spatial Dock), open Settings as a desktop tile, report global Agent activity in the Dynamic Island, and provide a 4-group `AutocompleteParts` slash command palette.

#### Scenario: Closing a live Agent tile preserves background execution
- **WHEN** the user clicks `Close` on a live Agent tile's title bar
- **THEN** the tile projection unmounts immediately without confirmation and without stopping the Agent
- **AND** the running Agent remains discoverable via Quick Open and the Agents Monitor Tile

#### Scenario: Focus a conversation on a scrolling desktop
- **WHEN** a draft, chat or reference opens
- **THEN** size it for its content, center the visible group while it fits, and keep the same placement in the Dock
- **AND** a new reference opens beside its source, taking the remaining width up to its preferred size when comfortable, otherwise scrolling just enough to expose it without squeezing earlier views
- **AND** use a reading width for drafts and conversations, a narrower default for Files and wider defaults for Diff and tools with their own navigation
- **AND** a draft becoming a conversation, closing a neighbor or filtering the desktop preserves each existing window's chosen width subject to available space and title controls
- **AND** Fill toggles even a single window between its chosen width and the usable width, and explicit Fit can reset visible windows to equal widths without changing order
- **AND** background conversations retain their own text and draft previews without a second editable composer
- **AND** the centered Dynamic Island prioritizes Agents needing a decision and shows concurrent global decision and running counts in one control, counting each Agent once across views

#### Scenario: Look away from a draft
- **WHEN** the user scrolls horizontally or drags the Dock viewport to inspect another window
- **THEN** retain the input destination and do not snap the desktop to another Agent
- **AND** if the draft is out of view, the first submit reveals its destination without sending
- **AND** returning to an earlier passage in a chat preserves the reading position while a chat left at its end follows new output

#### Scenario: A background Agent needs a decision
- **WHEN** a background request appears
- **THEN** the Dynamic Island updates its pending count without covering content, opening a window, moving the Dock or changing focus
- **AND** pending decisions remain available through the count until resolved

#### Scenario: Controls change during handoff
- **WHEN** the single-row tag needs more space than the default or dragged width
- **THEN** the tile grows to fit the controls and the desktop scrolls to reveal the active tile
- **AND** the Dock tracks the actual widths of tiles in the selected machine scope and the tile returns to its preferred width when space permits

### Requirement: Machine Switcher filters the desktop by execution location

The top-left control SHALL default to `All Machines` (`All` at narrow widths). It SHALL offer one level of machines with explicit lifecycle and pairing actions. It SHALL NOT offer project, Personal, Workstream, process or resource nodes.

#### Scenario: Filter work without mutating it
- **WHEN** the user chooses a machine
- **THEN** the workspace and Dock show its work and shared utilities, preserving hidden work, drafts, identity, grants and mounts
- **AND** the user can reveal all machines again, including from an empty selection
- **AND** filtering alone never boots, attaches, disconnects, mounts or exports

#### Scenario: Manage a machine explicitly
- **WHEN** the picker opens
- **THEN** Local VM shows lifecycle and availability, with explicit Boot, Open or Stop actions as applicable
- **AND** peer state distinguishes unattached, connecting, direct, relay, reconnecting and offline evidence, with explicit attachment, reconnection and disconnection actions
- **AND** the picker offers pairing and VM settings, and VM and peer work tiles identify their machine

#### Scenario: Create in the intended context
- **WHEN** the user starts a draft
- **THEN** it inherits a compatible focused binding, allows selecting another project or Personal on that draft and respects the selected execution machine
- **AND** an unsupported peer or unavailable VM cannot silently launch a local session
- **AND** Files targets the selected connection without selecting a different Agent on the basis of a project directory

### Requirement: Centered Alan Dynamic Island SHALL unify global agent telemetry, Alan menu, and Yield triage
`Alan.app` SHALL center a flat Swiss Plan 9 `Alan` Dynamic Island in the 40 pt System Bar between dual window-drag spacers (no hardware notch; honoring Light, Dark, Klein Blue, and Reduce Motion), locking the `Alan` wordmark at `0 pt` horizontal drift across states and transitions. Globally scoped, it SHALL show graphic-first wings (glyph + count), opening the Alan menu on the wordmark and the Agents Monitor Tile on the wings.

#### Scenario: Dynamic Island reflects global state with graphic-first wings and stationary wordmark
- **WHEN** zero Agents are running or paused and zero Yields are pending
- **THEN** the centered Dynamic Island renders only the pure flat `Alan` wordmark without capsule border, fill, or hardware notch styling, and the retired top-left `Agents Monitor` button, top-left floating `yield_notification` card, and disconnected centered `Agents Monitor` modal are absent
- **WHEN** one or more Agents run or pause in any machine (even one currently hidden by the Machine Switcher)
- **THEN** a right wing expands smoothly via spring transition (reduced under macOS Reduce Motion, with zero timers when idle) displaying a compact vector activity or pause glyph and tabular numeral with no verbose text labels or chevrons on the bar, while full descriptive copy remains in the tooltip and accessibility label
- **WHEN** any attached Agent in any machine emits a blocking Yield
- **THEN** a left amber wing expands smoothly with an attention glyph and global pending count directly on the System Bar regardless of the active machine filter
- **AND** the wordmark and counts have no enclosing border or fill. Hover and selection affect only the individual control
- **AND** across Quiet, Running/Paused, Needs You, Needs You + Running, and every animation frame, the `Alan` wordmark stays locked at `0 pt` horizontal drift from the window midpoint

#### Scenario: Separate the Alan menu from Monitor entry points
- **WHEN** the user clicks the wordmark, the pending count, the activity bars or the pause glyph
- **THEN** the wordmark opens the Alan menu. The other targets reveal the same global monitor Tile with Needs you, Running or All selected respectively
- **AND** External includes idle externally controlled Agents. Running counts only active work
- **AND** repeated entry changes the filter in place, preserving the machine selection, active conversation, draft and sending target
- **AND** the Tile can be moved, resized, filled, hidden and located through the Dock
- **AND** after a deliberate visit to another Agent, Back returns to the previous work and restores its sending target and horizontal position

#### Scenario: Review a Yield in the Monitor tile
- **WHEN** a user reviews a pending item
- **THEN** the Tile shows the chosen request and its origin. Back restores the list and Jump explicitly navigates to its Agent
- **AND** existing confirmation and typing guards apply. Expiry cannot retarget an action or deliver a steering note
- **AND** answering the last item leaves the monitor available. No other approval opens automatically
- **AND** Escape dismisses higher layers and request details before returning to work without interrupting an Agent

#### Scenario: Start with concurrent work
- **WHEN** there is no saved layout and the first live inventory has several Agents
- **THEN** place an automatic Monitor (20% of the usable viewport, bounded to 244–320 pt) to the left of the untouched conversation or draft. Use the remaining width for work, keeping the text and composer within a centered reading measure
- **AND** below the threshold for both columns and a 672 pt work tile, reveal the complete work tile with the Monitor accessible to the left
- **AND** later activity only updates the monitor and global counts. It cannot reopen a dismissed Tile or move the viewport
- **AND** opening Files reclaims automatic first-screen margins before budgeting a readable pair. Keep the Monitor beside that pair when at least 512 pt remains for Files. Preserve manually chosen or restored sizes

#### Scenario: Scan and inspect
- **WHEN** the user selects a row
- **THEN** compact groups expose human-readable task names, a single disambiguator and a second line for actionable context. Show request multiplicity before preview text and suppress stale progress when state is unknown
- **AND** details replace the list in a narrow monitor and sit alongside it at 500 pt or more. A deliberate Go to Agent or Jump changes work

#### Scenario: Distinguish delegation from a Workstream
- **WHEN** the Root Agent delegates an ordinary task, a persistent Workstream and a one-off task while another Agent needs attention
- **THEN** the pending item stays first and each live Agent contributes one row and one count
- **AND** show an observed parent separately from a current Workstream association, with explicit navigation to that parent
- **AND** missing or ambiguous ownership, inactive history, and independent processes sharing the same host do not establish a relationship or add live counts
