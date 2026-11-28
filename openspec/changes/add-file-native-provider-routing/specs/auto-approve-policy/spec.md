# Spec Delta

## MODIFIED Requirements

### Requirement: ConfinedSmart applies calibration-aware System 1 approval and fails closed
Under `TrustPosture::ConfinedSmart`, reviewer-judged escalations SHALL be
evaluated via the namespace-bound `/mnt/llm/system1/decide` handle with distinct
policy gates for `CalibrationKind::Calibrated` and `CalibrationKind::Uncalibrated`
responses based on actual returned provenance. Uncalibrated confidence SHALL NOT
be treated as calibrated probability. Any missing `/mnt/llm/system1` bind,
error, timeout, malformed response, stale authority revision, or below-threshold
confidence SHALL fail closed to one pending human request.

#### Scenario: Calibrated System 1 decision satisfies allow gate
- **WHEN** a reviewer-judged action under `ConfinedSmart` receives a
  `CalibrationKind::Calibrated` decision from `/mnt/llm/system1/decide` with
  verdict `allow`, predicate `safe == true`, confidence at or above the
  calibrated threshold, and risk score at or below the calibrated ceiling
- **THEN** the action executes inside the active OS confinement without
  interrupting the user

#### Scenario: Uncalibrated evaluator meets stricter gate or defers to human
- **WHEN** `/mnt/llm/system1/decide` returns an `Uncalibrated` decision (such as
  after explicit pool fallback to an uncalibrated model)
- **THEN** runtime applies the stricter uncalibrated policy thresholds rather
  than the calibrated thresholds
- **AND** escalates to a pending human approval request whenever those stricter
  thresholds are not met

#### Scenario: System 1 evaluator fails or times out
- **WHEN** `/mnt/llm/system1` is unbound, exceeds its deadline, returns
  malformed evidence, or is invalidated by a grant or posture change
- **THEN** Alan fails closed by presenting one correlated human approval
  request
- **AND** never treats the failure as implicit approval
