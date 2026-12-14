## MODIFIED Requirements

### Requirement: Global Needs You Yield bar separates blocking decisions from Inbox
`Alan.app` SHALL render a global blocking `Needs You` Yield bar in system chrome for cross-project human approvals and escalations, keeping non-blocking Cron Inbox digests out of the blocking bar.

#### Scenario: Yield bar cycles across projects and supports inline triage
- **WHEN** one or more attached projects have pending human approval or Yield requests
- **THEN** the Yield bar shows `[1/N]` cycling controls (`⌘J`), inline `Approve` and `Deny` actions, expandable inline `Inspect`, and `Jump ↗` to focus the requesting project and Process

#### Scenario: Cron Inbox digests remain non-blocking in project navigation
- **WHEN** an autonomous Cron run produces an informational digest without requiring human intervention
- **THEN** the digest increments the quiet unread indicator in Quick Open for that project and surfaces in the Root Inbox summary and the Inspector `Context` tab without triggering the blocking `Needs You` bar
