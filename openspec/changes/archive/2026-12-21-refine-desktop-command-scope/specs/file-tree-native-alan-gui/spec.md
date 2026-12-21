## ADDED Requirements

### Requirement: Desktop commands follow the scope of the selection
The desktop SHALL keep new chat in the Alan menu and on the keyboard. It SHALL leave Chat and Tape with the Agent window and avoid a permanent Agent, New chat or Diff button on the system bar. The focused file selection MAY expose a cross-window command there.

#### Scenario: A user starts a conversation from a project
- **WHEN** a project is active and the user opens the Alan menu
- **THEN** the new chat command identifies the inherited project and its shortcut
- **AND** Command-N starts a separate draft in that project and Shift-Command-N starts an unbound draft

#### Scenario: A user references selected lines
- **WHEN** a Namespace file opened from a live conversation has selected lines and owns focus
- **THEN** the bar offers Ask Alan with the selected range
- **AND** activating it or pressing Command-Return adds the path and line range to the original conversation's editable text draft without submitting it or modifying another conversation
- **AND** moving focus away from the file removes the selection action from the bar

#### Scenario: A user reviews project changes
- **WHEN** a turn has a completion receipt and the Host reports a project diff
- **THEN** the receipt offers to open the Host's current project changes in a separate Diff window
- **AND** without reported changes the receipt omits this action
- **AND** Command-D, /diff and Quick Open remain available for explicit inspection
