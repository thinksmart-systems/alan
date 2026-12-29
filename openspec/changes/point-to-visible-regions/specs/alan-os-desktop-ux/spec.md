## ADDED Requirements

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
