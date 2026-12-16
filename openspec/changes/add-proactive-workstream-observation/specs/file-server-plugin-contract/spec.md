## ADDED Requirements

### Requirement: Explicit observation checks a landed repair within delegated scope

The foreground watcher SHALL start observation only for an explicitly selected
read-only check bound to a project and an authorized set of consumers. It MUST
enforce existing trigger allowlists, self-suppression and confinement, verify
the merge and landed revision with the source owner, and limit evidence to
authorized destinations. It SHALL NOT invoke the self-iteration repair path.

#### Scenario: A closed pull request is insufficient evidence
- **WHEN** an eligible event says a pull request closed but a merge into the selected branch cannot be verified
- **THEN** the watcher does not investigate consumers or report an affected caller
- **AND** it distinguishes a confirmed unmerged change from unavailable evidence

#### Scenario: Untrusted text cannot broaden observation
- **WHEN** an event fails the actor or label policy or a comment asks to include another project
- **THEN** ineligible events start no work and text grants no access to another project

#### Scenario: A confirmed fix exposes a related caller
- **WHEN** the selected Host reads recognized persona files and an eligible landed repair moves role text into that layout
- **THEN** the watcher identifies the authorized caller still passing an ignored root file without another user prompt
- **AND** it excludes the corrected caller and the launch with no custom definition
- **AND** the local proposal identifies the source repair, Host and target revisions, caller evidence and one next decision
- **AND** it neither changes consumer files nor posts, pushes or opens a pull request

### Requirement: Observation preserves attention and reports incomplete coverage

The watcher SHALL retain inspectable coverage and issue at most one non-blocking
proposal per distinct finding in the authorized project across repeated events,
concurrent runs and restarts. It MUST check authority, freshness, cancellation
and budget before further work and publication. It SHALL NOT treat incomplete
inspection as a clean result or change ordinary scheduled digest behavior.

#### Scenario: Nothing relevant changed
- **WHEN** the watcher can verify there is no new relevant input
- **THEN** it spends no model call and creates no unread item

#### Scenario: No affected consumer
- **WHEN** the authorized inspection verifies that all consumers are corrected or do not use this contract
- **THEN** the watcher records the checked revisions without creating a proposal or unread item

#### Scenario: A changed target must be checked again
- **WHEN** the inspected caller or Host revision changes before the proposal can be published
- **THEN** the watcher withholds the stale proposal until it verifies the new evidence under current authority

#### Scenario: Duplicate delivery after a crash
- **WHEN** publication may have succeeded before progress was saved and the same finding recurs under another event ID
- **THEN** the watcher reconciles existing evidence before publication and preserves acknowledgement
- **AND** if the outcome cannot be resolved it records uncertainty without republishing

#### Scenario: A target is inaccessible or the budget runs out
- **WHEN** a target cannot be inspected within its current grants or limits
- **THEN** the watcher retains incomplete coverage without disclosing unauthorized content or claiming the target is unaffected

#### Scenario: A finding becomes stale
- **WHEN** a later authorized revision corrects the affected caller
- **THEN** the old recommendation is no longer actionable and the prior evidence remains inspectable within scope

#### Scenario: Authority changes during inspection
- **WHEN** the operator cancels or a required grant is revoked before publication
- **THEN** the watcher stops the affected work and publishes no result from it
- **AND** restarting requires current authorization
