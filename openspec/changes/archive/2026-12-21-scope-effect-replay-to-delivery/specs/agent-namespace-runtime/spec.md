## MODIFIED Requirements

### Requirement: Interrupted Tool effects retain uncertainty across turns

The Agent Machine SHALL represent missing Tool responses as unknown in model input and advise investigation before retry. It SHALL use the user turn, Tool call ID and canonical request together to identify redelivery, including across Process recovery. It SHALL reuse terminal outcomes and require explicit confirmation to redispatch an unresolved delivery. Fresh calls SHALL undergo current policy checks independently of matching arguments or command names.

#### Scenario: Host exits between commit and response

- **WHEN** a recovered Tool batch lacks one response
- **THEN** model input pairs that call with an unknown outcome and preserves other responses
- **AND** continuing the queue or extending the budget does not authorize replay of the outstanding delivery

#### Scenario: Fresh request follows an interruption

- **WHEN** a new Tool call or a new user turn requests the same operation
- **THEN** the previous uncertainty remains evidence and does not force confirmation of the fresh request

#### Scenario: User reverses and repeats an edit

- **WHEN** three authorized calls change A to B, B to A and A to B
- **THEN** all three execute and the file contains B
- **AND** redelivery of the third call reuses its receipt

#### Scenario: User rejects a retry

- **WHEN** the user rejects replay of the same unresolved delivery
- **THEN** no new effect is dispatched and the earlier uncertainty remains
- **AND** an unrelated request remains subject to its own policy and effect checks
