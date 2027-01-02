## ADDED Requirements

### Requirement: Select one execution owner for an inferred goal
Root SHALL distinguish answering, inspecting, reusing live work, resuming an exact checkpoint, starting independent work and requesting clarification. The Host SHALL validate current authority, binding, revision, isolation, lease and budget before dispatch.

#### Scenario: Shadow evaluation
- **WHEN** a candidate proposes a destination during qualification
- **THEN** record the proposed action for comparison without launching work, changing a project, requesting access or replacing the normal route

#### Scenario: A matching goal is active
- **WHEN** the user asks for progress on an existing goal
- **THEN** inspect its authorized evidence without launching a duplicate or changing its instructions

#### Scenario: A continuation becomes stale
- **WHEN** the selected checkpoint, owner, goal revision or authorization changes before dispatch
- **THEN** stop for fresh resolution without substituting another owner or reusing an old approval

### Requirement: Plan writes against the actual working copy
The Host SHALL enforce the requested access and source revision on the allocated workspace and retain the delivery and cleanup owner.

#### Scenario: A diagnostic needs only reading
- **WHEN** an authorized read-only task attempts to modify the source
- **THEN** the actual mount and execution boundary deny the write

#### Scenario: Writers compete
- **WHEN** two requests edit overlapping paths even through different grants
- **THEN** serialize coupled writes and permit independent isolated work only with verified base, writable scope and handoff
- **AND** reject a snapshot containing unrelated dirty edits when a clean commit was requested

#### Scenario: Handoff or cleanup is unsafe
- **WHEN** the destination changed, integration is unverified or the working copy is dirty, active or of uncertain ownership
- **THEN** preserve recoverable edits and withhold destructive cleanup
- **AND** reclaim only owned, inactive outputs after verified delivery and a fresh safety check

### Requirement: Recover independent subgoals without repeating effects
Root SHALL retain per-subgoal constraints, identity, dependency revisions and individual dispatch evidence across desktop and Host restarts.

#### Scenario: A reference project is mentioned
- **WHEN** the user requests changes to A using B as a reference
- **THEN** require authorized evidence from B and give B no edit task

#### Scenario: A dependent goal cannot start
- **WHEN** prerequisites are unverified, cyclic, stale or beyond current capacity
- **THEN** withhold dependent work and report the blockage without consuming an older receipt
- **AND** if the user requires all targets ready before starting, withhold the entire group on a failed preflight

#### Scenario: Restart after partial delivery
- **WHEN** A completed and delivery to B is uncertain at restart
- **THEN** reconcile each submission against the original records, retain A and surface uncertainty for B
- **AND** retry only a confirmed failed item under fresh valid authority without repeating A
- **AND** cancelling one independent item leaves siblings intact while group cancellation reaches every active descendant
