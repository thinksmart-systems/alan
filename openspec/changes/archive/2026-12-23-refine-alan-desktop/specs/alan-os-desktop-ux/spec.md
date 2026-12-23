## RENAMED Requirements
- FROM: `### Requirement: Swiss Plan 9 visual tokens SHALL enforce sharp 0–2px geometry, progressive disclosure, and reactive theming`
- TO: `### Requirement: Desktop surfaces SHALL distinguish the shared workspace, windows and controls`

## MODIFIED Requirements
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
