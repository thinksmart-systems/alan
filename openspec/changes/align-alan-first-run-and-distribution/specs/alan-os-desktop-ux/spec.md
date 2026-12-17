## ADDED Requirements

### Requirement: A first task starts in an ordinary draft

Without an explicit launch destination or remembered project the desktop SHALL open an editable draft without starting a Host. Choosing a project or opening provider setup SHALL preserve the text and SHALL NOT send it. Explicit commands SHALL use the command typography and existing command override without a model prerequisite.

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
- **THEN** Stop remains available and typing a follow-up exposes Queue and Steer with their keyboard shortcuts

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

## MODIFIED Requirements

### Requirement: Alan OS Spatial Shell SHALL unify chrome, adaptive tiling, pure visual Dock minimap, Settings tile, and 4-group Slash Commands
`Alan.app` SHALL present a 3-part OS shell (System Bar, horizontal Tile + Scroll workspace with single-row `36px` Acme Tag Bars, and `44px` Spatial Dock with zero-text micro-wireframe thumbnails), open Settings as a desktop tile, restrict the top Yield Bar to non-focused/background projects, and provide a 4-group `AutocompleteParts` slash command palette (Core, Workspace, Memory & Extensions, dynamic Skills) with in-place two-stage pickers.

#### Scenario: Closing a live Agent tile preserves background execution
- **WHEN** the user clicks `Close` on a live Agent tile's Acme Tag Bar
- **THEN** the tile projection unmounts immediately without confirmation and without stopping the Agent
- **AND** the running Agent remains discoverable via Quick Open, Overview, and the System Bar counter

#### Scenario: Focus a conversation on a scrolling desktop

- **WHEN** the first, second and third windows open at default widths
- **THEN** the first fills the workspace, two share it equally, and the third scrolls into view without squeezing the others
- **AND** Fill and Fit preserve the window order and restore the previous width
- **AND** background conversations retain their own text and draft previews without a second editable composer
- **AND** the system bar prioritizes background requests without counting the same foreground Chat decision twice
