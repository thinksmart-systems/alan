## ADDED Requirements

### Requirement: Independent recovery binds one authorized project inside the canonical Host

The Host SHALL accept scoped continuation only for an explicit durable
source and a currently authorized, matching project. The Host SHALL prevent
duplicate admission of the same recovery request and SHALL keep the shared
Root and siblings unchanged.

#### Scenario: Selection races a grant or ownership change

- **WHEN** the source becomes active or the project binding no longer matches before admission
- **THEN** the Host declines continuation and releases provisional resources without admitting work

#### Scenario: A recovery reply disappears

- **WHEN** the client loses the response after a scoped Process was created
- **THEN** reconciliation identifies the original operation or reports an unconfirmed result
- **AND** reconnection does not open another Process or replay a turn
