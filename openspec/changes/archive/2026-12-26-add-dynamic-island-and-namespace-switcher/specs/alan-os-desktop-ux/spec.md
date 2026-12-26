## ADDED Requirements

### Requirement: Top-left Namespace Switcher SHALL filter workspaces non-destructively across local and remote Hosts
`Alan.app` SHALL place a compact Namespace Switcher capsule at the top-left of the 40 pt System Bar defaulting to `All Namespaces` (`All` on narrow widths) and opening a two-level Host-to-Namespace popover (`This Mac · Host-Native`, `Local VM · default`, and `Alan Anywhere` peers) that absorbs the `Local VM` top-bar pill and filters workspace tiles and the Dock non-destructively without stopping Agents or losing drafts.

#### Scenario: Filter workspace non-destructively by Host and Namespace
- **WHEN** the user selects a specific Host or Namespace (such as `Local VM` or a paired remote peer's project domain) in the top-left Namespace Switcher
- **THEN** only matching workspace tiles plus utility tiles (`Settings` and `Welcome`) appear in the horizontal workspace and Spatial Dock minimap
- **AND** Agents running in hidden scopes continue executing and unsent drafts in hidden scopes are preserved intact
- **AND** when no tiles match the selected scope, an empty-scope prompt offers starting a new chat in that scope or returning to `All Namespaces`

#### Scenario: Manage Local VM and Alan Anywhere peers inline from the switcher
- **WHEN** the user opens the Namespace Switcher popover
- **THEN** each Host groups only `Personal` and active/open project domains (never a second full project sidebar), and the capsule compacts `All Namespaces` to `All` on narrow widths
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
`Alan.app` SHALL center a flat Swiss Plan 9 `Alan` Dynamic Island in the 40 pt System Bar between dual window-drag spacers (no hardware notch; honoring Light, Dark, Klein Blue, and Reduce Motion), locking the `Alan` wordmark at `0 pt` horizontal drift across states and transitions. Globally scoped, it SHALL show graphic-first wings (glyph + count), opening the Alan menu on the wordmark and a compact anchored Yield + Agents drawer on the wings.

#### Scenario: Dynamic Island reflects global state with graphic-first wings and stationary wordmark
- **WHEN** zero Agents are running or paused and zero Yields are pending
- **THEN** the centered Dynamic Island renders only the pure flat `Alan` wordmark without capsule border, fill, or hardware notch styling, and the retired top-left `Agents Monitor` button, top-left floating `yield_notification` card, and disconnected centered `Agents Monitor` modal are absent
- **WHEN** one or more Agents run or pause in any Host or Namespace (even one currently hidden by the Namespace Switcher)
- **THEN** a right wing expands smoothly via spring transition (reduced under macOS Reduce Motion, with zero timers when idle) displaying a compact vector activity or pause glyph and tabular numeral with no verbose text labels or chevrons on the bar capsule, while full descriptive copy remains in the tooltip and accessibility label
- **WHEN** any attached Agent in any Host or Namespace emits a blocking Yield
- **THEN** a left amber wing expands smoothly with an attention glyph and global pending count inside a neutral hairline capsule regardless of the active Namespace filter
- **AND** across Quiet, Running/Paused, Needs You, Needs You + Running, and every animation frame, the `Alan` wordmark stays locked at `0 pt` horizontal drift from the window midpoint

#### Scenario: Split click targets separate Alan menu from unified Island Drawer
- **WHEN** the user clicks the `Alan` wordmark inside the Dynamic Island
- **THEN** the Alan system menu opens and any open Island Drawer closes
- **WHEN** the user clicks either Dynamic Island status wing
- **THEN** the unified floating Island Drawer toggles directly beneath the Dynamic Island with smooth enter and exit transitions (honoring macOS Reduce Motion) and the Alan system menu closes
- **AND** clicking the transparent click-outside dismissal layer (without dimming the desktop behind a dark modal scrim) or pressing `Esc` dismisses the Island Drawer via LIFO overlay ordering without interrupting running Agents

#### Scenario: Unified Island Drawer triages Yields in place and lists Agents in flat rows
- **WHEN** a background Agent on another Host or hidden Namespace emits a blocking Yield while the Island Drawer is collapsed
- **THEN** a compact floating Yield strip anchors directly beneath the centered Dynamic Island (never over the top-left of the first tile) offering inline `Approve`, `Deny`, `Inspect`, `Jump`, `[1/N]` cycling, and `Dismiss`
- **AND** approving, denying, or answering the Yield resolves it in place without switching the user's active Namespace scope
- **AND** opening the expanded Island Drawer (`<= 440 pt` max width, neutral hairline border) pins pending Needs You triage above a single slim header row (compact filter pills plus `Scan`) and hairline-divided flat Agent rows showing host tags only for non-local Hosts; clicking a row reveals the target Agent directly (widening or switching scope if needed) while the trailing edge shows only a single contextual action when actionable

### Requirement: System Bar right zone SHALL retain only persistent safety boundaries and system utilities
The right zone of the 40 pt System Bar SHALL omit the `Local VM` pill and global `Ask Alan` selection action, retaining only persistent safety-boundary indicators (`Companion /mnt/term` with Takeover and `Primary Browser Bridge`), the `Update` indicator ring, `Settings`, and `Clock` (hidden on narrow widths).

#### Scenario: Right zone preserves active safety boundaries without top-bar clutter
- **WHEN** `Companion /mnt/term` or `Primary Browser Bridge` is active
- **THEN** its persistent safety-boundary pill (including Companion Takeover) remains visible in the right zone of the System Bar alongside `Update`, `Settings`, and `Clock`
- **AND** neither a `Local VM` pill nor a global `Ask Alan` button appears in the System Bar

## MODIFIED Requirements

### Requirement: Alan OS Spatial Shell SHALL unify chrome, adaptive tiling, pure visual Dock minimap, Settings tile, and 4-group Slash Commands
`Alan.app` SHALL present a 3-part OS shell (a three-zone 40 pt System Bar with Namespace Switcher, centered `Alan` Dynamic Island, and right safety/utility zone; horizontal Tile + Scroll workspace with 33 pt / 29 pt single-row title bars; and a 40 pt scope-filtered zero-text Spatial Dock), open Settings as a desktop tile, report global Agent activity in the Dynamic Island, and provide a 4-group `AutocompleteParts` slash command palette.

#### Scenario: Closing a live Agent tile preserves background execution
- **WHEN** the user clicks `Close` on a live Agent tile's title bar
- **THEN** the tile projection unmounts immediately without confirmation and without stopping the Agent
- **AND** the running Agent remains discoverable via Quick Open and the unified Island Drawer

#### Scenario: Focus a conversation on a scrolling desktop
- **WHEN** the first, second and third windows open at default widths
- **THEN** the first fills the workspace, two share it equally when both tags fit, and the third scrolls into view without squeezing the others
- **AND** Fill and Fit preserve the window order and restore the previous width
- **AND** background conversations retain their own text and draft previews without a second editable composer
- **AND** the centered Dynamic Island prioritizes Agents needing a decision and shows concurrent global decision and running counts in one control, counting each Agent once across views

#### Scenario: A background Agent needs a decision
- **WHEN** a background request appears
- **THEN** its compact Yield strip floats anchored directly beneath the centered Dynamic Island without resizing windows, overlapping the top-left of the first tile, or moving the Dock
- **AND** dismissing the strip leaves the decision pending and the Dynamic Island pending count visible

#### Scenario: Controls change during handoff
- **WHEN** the single-row tag needs more space than the default or dragged width
- **THEN** the tile grows to fit the controls and the desktop scrolls to reveal the active tile
- **AND** the Dock tracks the actual widths of tiles in the active Namespace scope and the tile returns to its preferred width when space permits

### Requirement: Desktop surfaces SHALL distinguish the shared workspace, windows and controls
All `apps/alan-gui` surfaces SHALL use a single inset desktop with separate flat windows, rounded controls and a centered `Alan` Dynamic Island capsule, keep internal runtime jargon out of primary chrome, prefill and focus Composer when clicking Starter Prompts, and update theme colors reactively without remounting the view tree.

#### Scenario: Starter Prompt prefills without blind submission
- **WHEN** the user clicks a Starter Prompt on the Project Launchpad
- **THEN** the prompt text populates the Composer draft and focuses the input without immediately sending it

#### Scenario: Change the workspace while editing
- **WHEN** the user opens Settings from the system bar or ⌘,
- **THEN** the desktop reveals the same Settings tile and General offers Look & Feel
- **AND** frame color, gap, density and title control choices persist locally without losing the draft or reordering existing windows
