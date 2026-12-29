## ADDED Requirements

### Requirement: Monitor actions stay bound to their evidence
The desktop SHALL revalidate the selected local project and the displayed item before an explicit action. The existing request review, AgentFS and project Inbox SHALL remain authoritative. Reading a source SHALL NOT answer a request, acknowledge a report, retry an operation or clear uncertainty.

#### Scenario: Two similar requests
- **WHEN** the user reviews one request from the expanded project summary
- **THEN** the existing decision UI targets only that boot, Agent and reviewed request
- **AND** switching projects or replacing the request before the click cannot retarget it

#### Scenario: Earlier work remains uncertain
- **WHEN** the latest action does not account for an unresolved action, uncertain submission or unknown tool effect
- **THEN** the user can inspect the affected Agent's actions, queue or continuity evidence respectively and return to the original draft
- **AND** fresh complete evidence of settlement removes the corresponding warning while missing coverage cannot establish zero

#### Scenario: One report handled
- **GIVEN** two one-shot workflows have produced reports while the desktop's canonical Host remains live
- **WHEN** the user explicitly marks one displayed run read
- **THEN** only that bound project's selected run is acknowledged and the desktop reloads authoritative unread state
- **AND** an unavailable or mismatched receipt cannot produce a success confirmation
