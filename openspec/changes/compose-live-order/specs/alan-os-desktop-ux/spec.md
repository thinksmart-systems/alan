## ADDED Requirements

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
