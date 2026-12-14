## ADDED Requirements

### Requirement: Delivery requires owner evidence

Deliver SHALL record target, acceptance criteria, authorized scope, revision or content identity, budget and effect identity. A turn ending SHALL NOT establish success. Persist waits and resume on correlated events after checking cancellation and authority.

#### Scenario: Local evidence has limited scope
- **WHEN** files, a local commit or a non-code artifact satisfy only part of the requested goal
- **THEN** report that evidence separately and require explicit authority and matching remote checks and review for any remaining publication

#### Scenario: The provider times out
- **WHEN** the effect may already have occurred
- **THEN** mark the outcome unknown and reconcile before retry. Retry only proven safe failures with bounded attempts and stop on cancellation or budget exhaustion

#### Scenario: A restart leaves an effect unresolved
- **WHEN** the owner cannot confirm whether an external operation occurred
- **THEN** keep the outcome unknown, withhold replay and allow manual reconciliation without claiming success

#### Scenario: A review arrives for an older revision
- **WHEN** the target changed while waiting
- **THEN** retain prior evidence and require verification of the current revision before delivery
