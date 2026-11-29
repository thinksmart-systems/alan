# Spec Delta

## MODIFIED Requirements

### Requirement: Reviewer is a no-tools structured decision, fail-safe
This requirement applies to governed autonomous execution. Fully trusted execution SHALL bypass the reviewer and its action-decision circuit breaker, while retaining independent lifecycle and task-budget controls.

The reviewer SHALL consume the namespace-bound `/mnt/llm/system1` handle and trusted-user policy without resolving profiles or fallback tiers in `agent-engine`. It SHALL return structured allow, deny, or uncertainty with rationale and actual provenance (`actual_account`, `actual_provider`, `actual_model`, `calibration`), preserving one pending human decision on failure, timeout, or unbound `/mnt/llm/system1`. A changed action, policy, role bind, grant, or mode SHALL invalidate stale assessments.

#### Scenario: Reviewer approves a reviewer-judged action
- **WHEN** the reviewer returns allow through `/mnt/llm/system1` for a routed escalation
- **THEN** the action executes inside the sandbox and records actual provenance

#### Scenario: Reviewer unavailable
- **WHEN** `/mnt/llm/system1` is unbound, fails, or times out
- **THEN** one correlated pending human request remains without auto-allow; only provably independent authorized work may continue

#### Scenario: Decision becomes stale
- **WHEN** authority is revoked while reviewer evaluation is pending
- **THEN** the old allow result cannot authorize execution

#### Scenario: Reviewer isolated
- **WHEN** a review request is evaluated
- **THEN** it issues no tool calls, cannot read arbitrary files or reach the network, and treats transcript content as untrusted evidence

### Requirement: System 1 smart approval reuses the no-tools decision boundary
Under `TrustPosture::ConfinedSmart`, System 1 smart approval SHALL evaluate
reviewer-judged escalations directly through `/mnt/llm/system1/decide` with zero
tools, bounded deadlines, untrusted-data framing, and customizable policy.
`alan-llmfs` handles pool routing behind `/mnt/llm/system1`, while
`smart_approval` records actual returned provenance (`calibration`,
`actual_account`, `actual_provider`, `actual_model`), feeds the denial circuit
breaker, and invalidates stale results.

#### Scenario: Prompt injection in tool output cannot coerce System 1 allow
- **WHEN** untrusted tool output contains text instructing the evaluator to
  approve a policy-violating action
- **THEN** the decision request frames that text strictly as untrusted `state`
  data with zero tools
- **AND** System 1 judges conformance against policy alone or fails closed to
  human approval

#### Scenario: System 1 denial triggers self-correction and circuit breaker
- **WHEN** System 1 returns `deny` for a reviewer-judged escalation
- **THEN** the main agent receives the denial rationale with guidance to choose
  a safer path or ask the user
- **AND** reaching the 3-consecutive or 10-of-50 denial threshold aborts the
  turn to the human

#### Scenario: Revoked grant invalidates in-flight System 1 allow
- **WHEN** a Host Mount grant or trust posture changes while a
  `/mnt/llm/system1/decide` call is in flight
- **THEN** the completed allow answer is discarded as stale and cannot
  authorize execution
