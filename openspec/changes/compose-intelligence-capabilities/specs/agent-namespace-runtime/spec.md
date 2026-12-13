## ADDED Requirements

### Requirement: Judgment cannot change explicit intent or authority

Machine and app callers SHALL keep explicit commands, selected handlers and targets authoritative. Model output SHALL remain advice subject to revalidation by the domain owner and existing policy. Waits SHALL release model resources and resume on correlated events.

#### Scenario: An explicit mode is provided
- **WHEN** a user submits `!` Shell or `:` Agent input
- **THEN** preserve the existing explicit mode without automatic Shell classification or an evaluator prerequisite

#### Scenario: An advisor suggests another Workstream
- **WHEN** shadow evaluation disagrees with the selected target
- **THEN** record bounded observations only. Never reroute, spawn, approve or mutate work based on a shadow result

#### Scenario: A qualified suggestion becomes stale
- **WHEN** a grant changes while awaiting a proposed plan
- **THEN** invalidate affected steps, recheck the current target and require any missing authorization before execution
