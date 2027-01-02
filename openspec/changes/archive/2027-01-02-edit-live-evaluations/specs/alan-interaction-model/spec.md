## ADDED Requirements

### Requirement: Change an evaluated program without leaving the work

Alan SHALL let a person review a supported checked calculation from its
originating Action, try changes on the same input and decide whether to
retain them. The original work SHALL remain usable if a candidate fails.

#### Scenario: Agent summarizes instead of copying a program

- **WHEN** the user opens a successful checked result and the Agent replied in ordinary prose
- **THEN** Alan identifies the reviewed program using the corresponding Action and evidence
- **AND** another message containing program text cannot substitute for that result

#### Scenario: Changed input or failed candidate

- **WHEN** a candidate fails or evidence no longer matches the reviewed work
- **THEN** Alan preserves the current binding and explains the gap
- **AND** a new evaluation cannot pass itself off as the earlier observation

#### Scenario: Retain an improvement

- **WHEN** the user accepts a verified change for one use and later undoes it
- **THEN** Alan restores the previous binding without rerunning external actions
- **AND** a different project must supply its own input and permissions

#### Scenario: A selected result becomes hidden

- **WHEN** an edited view excludes the selected object
- **THEN** Alan does not silently target a different object or claim an unknown control identity
- **AND** applicable operations describe the current binding and respect caller authority
