## ADDED Requirements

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
