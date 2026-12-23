# project-artifact-goals Specification

## Purpose

Keep owner-defined requirements across sessions and verify the authorized files independently of an agent’s completion claim.

## Requirements

### Requirement: Owner-authored goals survive turn and process boundaries
Alan SHALL keep the objective, artifact assertions, grant identity and revision in the System Store. Only an explicit owner operation with the matching revision may replace requirements. Replacement SHALL invalidate prior evidence.

#### Scenario: A later owner revision supersedes a prior check
- **WHEN** the owner replaces a goal with a checked revision and reopens it in another CLI process
- **THEN** the new requirements are visible, the prior receipt is absent and stale operations fail

### Requirement: Independent artifact evidence
An explicit check SHALL read only bounded artifacts through the current saved grant at its pinned revision and record the digest and assertion failures where available. Unavailable, oversized or malformed required inputs SHALL NOT produce acceptance.

#### Scenario: The model claims success after writing an unexpected property
- **WHEN** an artifact contains a key outside the declared allowed set
- **THEN** the check reports rejection without disclosing file content or performing a repair

#### Scenario: A grant has changed
- **WHEN** a grant is revoked or replaced after goal creation
- **THEN** Alan rejects a new check under that goal

### Requirement: Opt-in objective reference
A scoped MCP follow-up SHALL project only the referenced objective for the matching saved grant and current revision. The goal SHALL confer no permission to start a turn, use a tool or restore a stopped process.

#### Scenario: A scoped controller supplies a goal from a different grant
- **WHEN** the caller submits a goal reference not bound to its session
- **THEN** the request fails before dispatch and no goal content is sent

### Requirement: A bound submission has an independent verdict
For a completed goal-bound submission, MCP wait SHALL report artifact_check separately from turn_status. A failed, missing or unavailable check SHALL NOT count as acceptance. A wait timeout SHALL NOT dispatch a new attempt.

#### Scenario: Goal revision changes while the model runs
- **WHEN** a submission bound to a previous revision reaches its terminal event
- **THEN** MCP reports an unavailable check without accepting the new revision or repeating the turn
