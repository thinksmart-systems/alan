## MODIFIED Requirements

### Requirement: Desktop commands follow the scope of the selection
The desktop SHALL keep new chat in the Alan menu and on the keyboard. It SHALL leave Chat and Tape with the Agent window and avoid permanent Agent, New chat, Diff, or `Ask Alan` buttons on the system bar. Line selections inside a `Files` preview SHALL expose contextual `Ask Alan` directly beside the selected lines with an anchored destination chooser and a preview footer fallback.

#### Scenario: A user starts a conversation from a project
- **WHEN** a project is active and the user opens the Alan menu
- **THEN** the new chat command identifies the inherited project and its shortcut
- **AND** Command-N starts a separate draft in that project and Shift-Command-N starts an unbound draft

#### Scenario: A user references selected lines
- **WHEN** a `Files` tile opened from a live conversation has selected lines in preview
- **THEN** a floating contextual `Ask Alan` pill with the selected line range appears beside the selected line or cursor inside the preview (clamped within the viewport), with a footer fallback in the preview status bar when scrolled out of view, and no `Ask Alan` button appears in the global system bar
- **AND** when the originating Agent still has a matching mount, activating it or pressing Command-Return adds the path and line range to the original conversation's editable text draft without submitting it or modifying another conversation
- **AND** clearing the selection dismisses the floating pill

#### Scenario: Choose a draft for a selection
- **WHEN** the user opens the `Ask Alan` destination menu from the floating pill chevron
- **THEN** the menu anchors beside the floating pill, offers a new conversation, and shows the status of live Agents in that boot with a matching readable mount for the file
- **AND** selecting a recipient adds only the path and line range to its editable draft without granting access, sending input or changing control
- **AND** the default action uses a new draft if the originating conversation is gone
- **AND** an unavailable explicit recipient or a command draft must not redirect the reference to another Agent

#### Scenario: A user reviews project changes
- **WHEN** a turn has a completion receipt and the Host reports a project diff
- **THEN** the receipt offers to open the Host's current project changes in a separate Diff window
- **AND** without reported changes the receipt omits this action
- **AND** Command-D, /diff and Quick Open remain available for explicit inspection
