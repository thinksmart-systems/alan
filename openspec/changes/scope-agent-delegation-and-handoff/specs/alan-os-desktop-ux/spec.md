## MODIFIED Requirements

### Requirement: Alan OS Spatial Shell SHALL unify chrome, adaptive tiling, pure visual Dock minimap, Settings tile, and 4-group Slash Commands
`Alan.app` SHALL present a 3-part OS shell (System Bar, horizontal Tile + Scroll workspace with single-row `36px` Acme Tag Bars, and `44px` Spatial Dock with zero-text micro-wireframe thumbnails), open Settings as a desktop tile, restrict the top Yield Bar to non-focused/background projects, and provide a 4-group `AutocompleteParts` slash command palette (Core, Workspace, Memory & Extensions, dynamic Skills) with in-place two-stage pickers.

#### Scenario: Closing a live Agent tile preserves background execution
- **WHEN** the user clicks `Close` on a live Agent tile's Acme Tag Bar
- **THEN** the tile projection unmounts immediately without confirmation and without stopping the Agent
- **AND** the running Agent remains discoverable via Quick Open, Overview, and the System Bar counter

#### Scenario: Focus a conversation on a scrolling desktop

- **WHEN** the first, second and third windows open at default widths
- **THEN** the first fills the workspace, two share it equally when both tags fit, and the third scrolls into view without squeezing the others
- **AND** Fill and Fit preserve the window order and restore the previous width
- **AND** background conversations retain their own text and draft previews without a second editable composer
- **AND** the system bar prioritizes background requests without counting the same foreground Chat decision twice

#### Scenario: Controls change during handoff
- **WHEN** the single-row tag needs more space than the default or dragged width
- **THEN** the tile grows to fit the controls and the desktop scrolls to reveal the active tile
- **AND** the Dock tracks the actual widths and the tile returns to its preferred width when space permits
