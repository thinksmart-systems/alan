## ADDED Requirements

### Requirement: Inspect a built-in Monitor rule and share its captured evaluation

The native Monitor SHALL expose the compiled ordering source and its content
identity, available build provenance and edit boundary. It SHALL let the user
inspect the captured state decision and explicitly carry the same comparison
into a named live Agent draft without dispatching a command or granting access.

#### Scenario: Inspect without a checkout

- **WHEN** the user opens the definition of a selected pair
- **THEN** the GUI shows the Rust ranking and comparison compiled into this build, its source location, content identity and need to rebuild to edit
- **AND** missing build metadata is explicit and no local checkout or network access is required

#### Scenario: Refer to this comparison from Alan

- **WHEN** the user previews a comparison and confirms the destination
- **THEN** a removable reference carries the definition identity and frozen sort inputs, order, decision and evidence limits to that draft
- **AND** refresh cannot substitute a new comparison, a changed or unavailable destination cannot receive it, and attachment preserves unsent text
- **AND** no prompt, request body or receipt content is copied, and sending requires a separate user action

#### Scenario: Explain how a state was derived

- **WHEN** the user inspects either captured state
- **THEN** the decision identifies its actual classification condition and relevant observation, request and queue evidence
- **AND** missing, stale or partial observations remain distinguishable from confirmed inactivity and external outcomes
