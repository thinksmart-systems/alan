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

#### Scenario: Review the paused queue after revoking client writes
- **WHEN** a user revokes an external client’s write access during a turn
- **THEN** distinguish the running turn from paused work and keep access controls out of the conversation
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
`Alan.app` SHALL present a 3-part OS shell (a three-zone 40 pt System Bar with Namespace Switcher, centered `Alan` Dynamic Island, and right safety/utility zone; horizontal Tile + Scroll workspace with 33 pt / 29 pt single-row title bars; and a 40 pt scope-filtered zero-text Spatial Dock), open Settings as a desktop tile, report global Agent activity in the Dynamic Island, and provide a 4-group `AutocompleteParts` slash command palette.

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
- **AND** the Dock tracks the actual widths of tiles in the active Namespace scope and the tile returns to its preferred width when space permits

### Requirement: Desktop surfaces SHALL distinguish the shared workspace, windows and controls
All `apps/alan-gui` surfaces SHALL use a single inset desktop with separate flat windows, rounded controls and a centered `Alan` Dynamic Island, keep internal runtime jargon out of primary chrome, prefill and focus Composer when clicking Starter Prompts, and update theme colors reactively without remounting the view tree.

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
- **THEN** Stop remains available and typing a message offers immediate guidance by default and an explicit Queue action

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
- **AND** typing a message moves Stop to the chevron menu alongside Queue
- **AND** after the draft clears, Stop replaces the chevron without overlapping the previous send arrow

#### Scenario: Send while an Agent is running
- **WHEN** the user types a message during a running turn
- **THEN** the main send button guides the running turn and the chevron offers Queue for a later turn
- **AND** Return defaults to immediate guidance, Command-Return to Queue and Shift-Return to a new line
- **AND** General keyboard shortcuts can swap the two send shortcuts without changing the buttons or idle submission

### Requirement: Top-left Namespace Switcher SHALL filter workspaces non-destructively across local and remote Hosts
`Alan.app` SHALL place a compact Namespace Switcher at the top-left of the 40 pt System Bar defaulting to `All Namespaces` (`All` on narrow widths) and opening a two-level Host-to-Namespace popover (`This Mac · Host-Native`, `Local VM · default`, and `Alan Anywhere` peers) that absorbs the `Local VM` top-bar pill and filters workspace tiles and the Dock non-destructively without stopping Agents or losing drafts.

#### Scenario: Filter workspace non-destructively by Host and Namespace
- **WHEN** the user selects a specific Host or Namespace (such as `Local VM` or a paired remote peer's project domain) in the top-left Namespace Switcher
- **THEN** only matching workspace tiles plus utility tiles (`Settings` and `Welcome`) appear in the horizontal workspace and Spatial Dock minimap
- **AND** Agents running in hidden scopes continue executing and unsent drafts in hidden scopes are preserved intact
- **AND** when no tiles match the selected scope, an empty-scope prompt offers starting a new chat in that scope or returning to `All Namespaces`

#### Scenario: Manage Local VM and Alan Anywhere peers inline from the switcher
- **WHEN** the user opens the Namespace Switcher popover
- **THEN** each Host groups only `Personal` and active/open project domains (never a second full project sidebar), and the switcher compacts `All Namespaces` to `All` on narrow widths
- **AND** `Local VM · default` displays its truthful lifecycle state (`Running`, `Stopped`, or `Unavailable`) with inline `Boot` or stop/open controls without a separate right-side `Local VM` top-bar pill
- **AND** paired `Alan Anywhere` peers display truthful connection indicators (`Direct`, `Relay`, `Reconnecting`, or `Offline`) with inline `Attach` or `Disconnect` controls and active namespaces when attached
- **AND** the popover footer links directly to device pairing and workstation settings

#### Scenario: Scope-aware creation and selective host badges
- **WHEN** a specific Host or Namespace is selected and the user invokes `⌘N` or `⌘⇧B` (`Files`)
- **THEN** the new draft or `Files` tile targets that selected Host/Namespace
- **WHEN** `All Namespaces` is active
- **THEN** `⌘N` opens a Blank Draft with explicit target disclosure/selection
- **AND** only tiles belonging to `Local VM` or `Alan Anywhere` remote peers show a lightweight host badge in their title bar while local Host-Native tiles omit it

### Requirement: Centered Alan Dynamic Island SHALL unify global agent telemetry, Alan menu, and Yield triage
`Alan.app` SHALL center a flat Swiss Plan 9 `Alan` Dynamic Island in the 40 pt System Bar between dual window-drag spacers (no hardware notch; honoring Light, Dark, Klein Blue, and Reduce Motion), locking the `Alan` wordmark at `0 pt` horizontal drift across states and transitions. Globally scoped, it SHALL show graphic-first wings (glyph + count), opening the Alan menu on the wordmark and the Agents Monitor Tile on the wings.

#### Scenario: Dynamic Island reflects global state with graphic-first wings and stationary wordmark
- **WHEN** zero Agents are running or paused and zero Yields are pending
- **THEN** the centered Dynamic Island renders only the pure flat `Alan` wordmark without capsule border, fill, or hardware notch styling, and the retired top-left `Agents Monitor` button, top-left floating `yield_notification` card, and disconnected centered `Agents Monitor` modal are absent
- **WHEN** one or more Agents run or pause in any Host or Namespace (even one currently hidden by the Namespace Switcher)
- **THEN** a right wing expands smoothly via spring transition (reduced under macOS Reduce Motion, with zero timers when idle) displaying a compact vector activity or pause glyph and tabular numeral with no verbose text labels or chevrons on the bar, while full descriptive copy remains in the tooltip and accessibility label
- **WHEN** any attached Agent in any Host or Namespace emits a blocking Yield
- **THEN** a left amber wing expands smoothly with an attention glyph and global pending count directly on the System Bar regardless of the active Namespace filter
- **AND** the wordmark and counts have no enclosing border or fill. Hover and selection affect only the individual control
- **AND** across Quiet, Running/Paused, Needs You, Needs You + Running, and every animation frame, the `Alan` wordmark stays locked at `0 pt` horizontal drift from the window midpoint

#### Scenario: Separate the Alan menu from Monitor entry points
- **WHEN** the user clicks the wordmark, the pending count, the activity bars or the pause glyph
- **THEN** the wordmark opens the Alan menu. The other targets reveal the same global monitor Tile with Needs you, Running or All selected respectively
- **AND** External includes idle externally controlled Agents. Running counts only active work
- **AND** repeated entry changes the filter in place, preserving the Namespace, active conversation, draft and sending target
- **AND** the Tile can be moved, resized, filled, hidden and located through the Dock
- **AND** after a deliberate visit to another Agent, Back returns to the previous work and restores its sending target and horizontal position

#### Scenario: Review a Yield in the Monitor tile
- **WHEN** a user reviews a pending item
- **THEN** the Tile shows the chosen request and its origin. Back restores the list and Jump explicitly navigates to its Agent
- **AND** existing confirmation and typing guards apply. Expiry cannot retarget an action or deliver a steering note
- **AND** answering the last item leaves the monitor available. No other approval opens automatically
- **AND** Escape dismisses higher layers and request details before returning to work without interrupting an Agent

#### Scenario: Start with concurrent work
- **WHEN** several Agents are present at launch, reconnect or later in a session
- **THEN** update the global counts without opening the Monitor, changing focus or moving the viewport
- **AND** only user action or opt-in restoration of a visible Monitor can reveal it. Restore hidden layouts as hidden
- **AND** keep clients awaiting delegation in External. Count an Agent in Needs You only for a live pending request, independent of client write access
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

### Requirement: System Bar right zone SHALL retain only persistent safety boundaries and system utilities
The right zone of the 40 pt System Bar SHALL omit the `Local VM` pill and global `Ask Alan` selection action, retaining only persistent safety-boundary indicators (`Companion /mnt/term` with Takeover and `Primary Browser Bridge`), the `Update` indicator ring, `Settings`, and `Clock` (hidden on narrow widths).

#### Scenario: Right zone preserves active safety boundaries without top-bar clutter
- **WHEN** `Companion /mnt/term` or `Primary Browser Bridge` is active
- **THEN** its persistent safety-boundary pill (including Companion Takeover) remains visible in the right zone of the System Bar alongside `Update`, `Settings`, and `Clock`
- **AND** neither a `Local VM` pill nor a global `Ask Alan` button appears in the System Bar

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

### Requirement: Inspect a built-in Monitor rule and share its captured evaluation

The native Monitor SHALL expose the compiled ordering source and its content
identity, available build provenance and edit boundary. It SHALL let the user
inspect the captured state decision and explicitly carry the same comparison
into a named live Agent draft without dispatching a command or granting access.

#### Scenario: Inspect without a checkout

- **WHEN** the user opens the definition of a selected pair
- **THEN** the GUI shows the Rust ranking and comparison compiled into this build, its source location, content identity and need to rebuild to edit
- **AND** missing build metadata is explicit and no local checkout or network access is required

#### Scenario: Refer to this comparison from Alan

- **WHEN** the user previews a comparison and confirms the destination
- **THEN** a removable reference carries the definition identity and frozen sort inputs, order, decision and evidence limits to that draft
- **AND** refresh cannot substitute a new comparison, a changed or unavailable destination cannot receive it, and attachment preserves unsent text
- **AND** no prompt, request body or receipt content is copied, and sending requires a separate user action

#### Scenario: Explain how a state was derived

- **WHEN** the user inspects either captured state
- **THEN** the decision identifies its actual classification condition and relevant observation, request and queue evidence
- **AND** missing, stale or partial observations remain distinguishable from confirmed inactivity and external outcomes

### Requirement: Try and keep a local Monitor order

The Monitor SHALL let the user evaluate a local draft on frozen inputs without changing Agent behavior, suppressing decision alerts, losing drafts, navigating away or invoking a model.

#### Scenario: Try unknown effects first

- **WHEN** two rows are compared and the user tries unknown first
- **THEN** show positions before and after one stable partition of the captured list, preserving built-in order within each group
- **AND** any missing, denied, stale or incomplete observation preserves the built-in order for the whole list and explains the gap
- **AND** a refresh cannot replace captured facts or silently apply an obsolete draft

#### Scenario: Specify an example and adopt locally

- **WHEN** the user specifies the desired order for the selected pair and saves it
- **THEN** replay the minimal example against a candidate without retaining private row contents or activating that candidate
- **AND** explicit adoption changes only this local Monitor and requires a compatible current revision and passing examples

#### Scenario: Restart and undo

- **WHEN** the user restarts and undoes the accepted selection
- **THEN** restore the previous binding without repeating work
- **AND** conflicting writers or unsupported data cannot be silently overwritten

### Requirement: Refer to visible work without operating it

The desktop SHALL let the user select visible views and interior spaces on a read-only representation of the scoped strip. Adding an ordinary tile SHALL require no new selection command, Agent registration or question template.

#### Scenario: Capture before asking

- **WHEN** two same-labelled views are visible with a gap
- **THEN** keyboard and pointer choices distinguish them and the gap
- **AND** selection and cancellation do not dispatch to the original views

#### Scenario: Freeze the evidence

- **WHEN** a user reviews one selection and the layout changes
- **THEN** the attachment retains the reviewed evidence and its limits without disclosing adjacent contents
- **AND** no selection confers permission or claims historical causes

#### Scenario: Keep the intended recipient

- **WHEN** the live recipient is replaced or a new draft changes environment before submission
- **THEN** preserve the draft and require review instead of sending the old observation
- **AND** commands do not consume attached observations

#### Scenario: Continue the same work

- **WHEN** an authorized reader restores the retained conversation
- **THEN** the submitted observation travels with the question without resolving a former tile ID against a new display

#### Scenario: Quote a passage from a previously unregistered tile

- **WHEN** a user selects ordinary selectable text and chooses Add selection to message… from the native selection menu
- **THEN** the desktop previews just the selected text, its available UTF-16 start, tile and build context
- **AND** the user can widen the selection to its visible containing tile without sending the excerpt
- **AND** empty, unsettled or oversized selections cannot replace the reviewed text with a guess

#### Scenario: Refer to the same attachment more than once

- **WHEN** the user inserts an attachment label into a live or blank draft
- **THEN** insert at the matching editor's known caret or append if that position is unavailable
- **AND** the message identifies that attachment once, preserves distinct labels, and omits the attachment on the command path

### Requirement: Point to a region from the original draft

The desktop SHALL let the user indicate a point or rectangle in visible tile
space before deciding what to ask. The shared desktop SHALL own selection.
It SHALL require no tile-specific handler, registration, question template
or framework inspector. A selection SHALL confer no access or ability to act.

#### Scenario: A new tile draws two identical controls

- **WHEN** the user enters selection and points to or drags over one control
- **THEN** review distinguishes the chosen location within the visible tile even if neither control exposes text
- **AND** no original control is pressed and cancellation leaves the original draft intact
- **AND** keyboard selection remains available without using the underlying control

#### Scenario: Content changes under a selection

- **WHEN** a location is ambiguous, clipped across subjects or inconsistent with the layout
- **THEN** the user can explicitly reselect without silently binding a new subject
- **AND** a recorded region describes only its captured geometry and approved context, without inferring hidden controls or actions

#### Scenario: Return to yesterday's observation

- **WHEN** a follow-up uses a retained observation
- **THEN** the submitted evidence is distinct from instructions and never resolves a recycled tile number into a live target
- **AND** any current fact requires a fresh authorized source and an inaccessible source remains unavailable

#### Scenario: Correct a proposal

- **WHEN** the user points out a counterexample in a returned proposal
- **THEN** the same draft can refer to that evidence again without granting execution or changing preferences
- **AND** removing a final inline mention removes its associated observation from the next submission

### Requirement: Compose a local method with a second order

The desktop SHALL let a user deliberately reuse an ordering method in
another view. The consumer SHALL supply its own current authorized inputs
and retain its own matching, grouping, tie order and actions.

#### Scenario: Reuse the Monitor method on a search

- **WHEN** I preview the Monitor method on matching live work in Quick Open
- **THEN** I can see the binding, effective method and effect before applying
- **AND** decision alerts, unrelated items and saved work keep their positions

#### Scenario: Change a source after linking it

- **WHEN** I change Monitor's accepted revision
- **THEN** a follower uses it on the next evaluation, a pin keeps its revision and an edited fork retains its own choice and origin across restart
- **AND** I can undo the last local binding change without changing Monitor

#### Scenario: Evidence or a binding is unavailable

- **WHEN** a required input is missing, stale or inaccessible, or a stored dependency is incompatible
- **THEN** the consumer identifies the gap and preserves its original order
- **AND** no extra access is requested and no partial evaluation is applied
- **AND** a stale preview cannot overwrite a later edit

### Requirement: Compose personal methods in a running Alan

Alan SHALL let a person or Agent inspect, propose and evaluate named pure
definitions over explicit values. A saved composition SHALL be callable by
another definition without a rebuild, a special prompt or a new UI control.

#### Scenario: Reuse a derived value

- **WHEN** I name a predicate after installation, filter a collection with it and call that selection from another method
- **THEN** I can inspect the source and dependency identities and run the new method on fresh inputs offline
- **AND** evaluating a document grants no access to any underlying source

#### Scenario: Refuse an unsafe or incompatible proposal

- **WHEN** a reference is missing or cyclic, an input is incompatible, a bound is exceeded or an example fails
- **THEN** Alan identifies the problem without accepting the proposal or changing the original work

#### Scenario: Choose a method locally

- **WHEN** I preview a new method in a compatible desktop use
- **THEN** I can compare the result and choose its scope before accepting
- **AND** changed inputs or preferences invalidate the pending comparison
- **AND** I can recover the previous selection and a denied observation cannot cause a partial reorder

### Requirement: Opt-in desktop recovery SHALL preserve eligible work without changing authority
The desktop SHALL remember the monitor's visibility, width and place and restore eligible workspace views when reopening is enabled. Saved layout hints SHALL NOT create a host, a grant or a project binding.

#### Scenario: Reconnect to the same live Agent
- **WHEN** a saved canonical host and Agent are observed running again in the same boot
- **THEN** reconnect the saved view and unsent text, preserve the selected stage and restore the adjacent diff or an authorized file
- **AND** only restore an eligible file when its grant and Agent access are revalidated, without stealing focus after navigation

#### Scenario: Keep drafts when recovery is unavailable
- **WHEN** the previous session cannot be verified or the user explicitly opens a different target
- **THEN** do not send or silently retarget text to the new Agent
- **AND** keep the draft for recovery, offering a copy into an unsent draft and confirmation before discarding it

### Requirement: Live Agent tiles independent of focus

Every open Agent tile SHALL retain its own observed conversation, streaming text and state across keyboard focus changes. A focus change alone SHALL NOT initiate a Host attachment, replace the conversation with a peer summary, or present a connection transition.

#### Scenario: Concurrent observation

- **WHEN** two open tiles refer to different Agents on one live Host and the reader alternates between them
- **THEN** their subscriptions survive, including while outside the viewport, and opening the same Agent again reveals its existing editable tile
- **AND** closing the last background view releases its observers and late observations cannot populate another view

#### Scenario: Input remains scoped

- **WHEN** the user selects a tile for which a fresh control snapshot is pending
- **THEN** its own observed display stays available without authorizing writes from cached evidence or another Agent

#### Scenario: Empty conversations

- **WHEN** the user alternates between an empty session and a new draft
- **THEN** the layout of the empty conversation and composer remains consistent and draft-only actions do not change the session identity

#### Scenario: A launch resolves to an existing editor

- **WHEN** a draft, restored view or Root alias resolves to a process that already has an editable tile on that Host
- **THEN** the desktop retains one editable tile for that process and preserves the active tile and its unsent work
- **AND** a read-only Tape or an Agent on another Host with the same process number remains independent

#### Scenario: Editing across a focus handoff

- **WHEN** keyboard ownership moves between Agents or unbound tiles
- **THEN** each Host and Agent pair or unbound tile retains its own text, references and mounts in place
- **AND** an event from a previous editor cannot submit another draft, and pending control evidence never disables local typing
- **AND** a failed launch retains the unbound tile’s mounts for retry and a late failure cannot overwrite a newer draft

### Requirement: Extend a personal method without rebuilding the desktop

Alan SHALL let the user inspect a method, give a selected Agent a reviewed
copy, compare a proposed change on the original work and choose whether to
adopt it. A pure Rust implementation SHALL compose by the ordinary call
mechanism and have a bounded, revocable execution lifetime.

#### Scenario: Review a reply in context

- **WHEN** the selected Agent returns a method for the reviewed request
- **THEN** I can compare it without copying a document
- **AND** a different recipient, stale input or changed base cannot silently substitute a result

#### Scenario: Extend a calculation

- **WHEN** an operation is missing from the installed language
- **THEN** Alan can build a confined Rust candidate, test it against retained examples and call it in another definition
- **AND** a rejected build, failed test, revoked revision or exceeded budget cannot replace working behavior
- **AND** I can inspect the source, retain an older version and undo a change

#### Scenario: Use the result again

- **WHEN** I choose a saved method as a command
- **THEN** I can see which work it evaluated, inspect the result and revisit the definition without installing a special control

### Requirement: Reprogrammable commands share a bounded execution contract
Alan SHALL support offline TypeScript and typed Rust commands over explicit
values, preserve existing command revisions and keep adoption under user
control. Authoring SHALL use existing grants and require no manually
provisioned build session.

#### Scenario: Another author reuses a result
- **WHEN** two independent sources contain the same private name
- **THEN** the author can compose them without changing either source
- **AND** evaluation checks their dependencies and examples without installing anything

#### Scenario: Change a built-in while using it
- **WHEN** a user finds a shipped command or a saved one by name
- **THEN** the same actions expose its source, revision and examples and compare a candidate on captured data
- **AND** the user can apply, reuse and undo it without losing the original

#### Scenario: Preserve working definitions
- **WHEN** replay differs or a command exceeds its execution budget
- **THEN** Alan rejects the candidate and preserves the last accepted definition and pinned uses

### Requirement: Authors can test a command against its real contract
Alan SHALL expose actual input and result contracts, including unavailable
facts. It SHALL support factoring a simple bounded batch through a named
TypeScript or typed Rust function and identify the failing definition and
example on a failed check without including private values in diagnostics.

#### Scenario: Test a helper on a batch
- **WHEN** the author extracts a simple operation on each of 128 small integers
- **THEN** the inline and imported versions produce the same values
- **AND** excessive work and precision loss are still rejected

#### Scenario: Diagnose a failed check
- **WHEN** a nested definition fails on a saved example
- **THEN** the author can locate the failure and distinguish type, budget and build errors without revealing the input

#### Scenario: Inspect the data available to a command
- **WHEN** the author requests the contract of a supported use
- **THEN** it matches the projected data and describes missing evidence and the expected result

### Requirement: Authors can reuse ordinary source without acquiring authority
Alan SHALL let authors check a pure TypeScript computation from Code Mode
as a reusable command over explicit values and compare ordinary source
against a retained legacy rule before adopting a change.

#### Scenario: Reuse one-off source
- **WHEN** the author checks the same computation with new examples
- **THEN** the source is reusable without carrying over credentials, handles or access to the namespace
- **AND** adoption remains a separate user decision

#### Scenario: Replace a legacy rule
- **WHEN** the same rule is expressed as an ordinary function
- **THEN** compare retained examples and current inputs before replacement
- **AND** reject a mismatch, preserve pins and support undo after a successful change

#### Scenario: Identify a broken source before trying an example
- **WHEN** a source file cannot be resolved for a named definition
- **THEN** the author sees the safe failure reason and, when available, the definition and module
- **AND** the error hides unsafe labels, private paths and raw host diagnostics

### Requirement: Transition script commands as a complete library

The desktop SHALL preserve original data and publish the TypeScript
library only when every retained program, binding and historical
snapshot has been verified. New script definitions SHALL be TypeScript.

#### Scenario: An old pin cannot migrate
- **WHEN** the active source checks but one retained pin or undo entry fails
- **THEN** the original file remains unchanged and the whole transition stops

#### Scenario: Finish once
- **WHEN** every retained entry verifies and the source remains current
- **THEN** a single publication preserves the original and all relationships
- **AND** reopening and undo use the migrated definitions without executing old script source
