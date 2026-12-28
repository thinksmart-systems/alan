## ADDED Requirements

### Requirement: Self-hosting is demonstrated across successive running builds

A self-hosting claim SHALL identify its tested scope and demonstrate two
successive supervised self-development transitions from A to B and from the
running B to C. Each SHALL meet the existing foreground self-development
requirement. Alan SHALL perform implementation, testing, correction and
candidate launch without external coding-agent or operator implementation
or rescue. Independent verification SHALL cover both freshly launched builds.

#### Scenario: The successor develops the next version

- **WHEN** B begins a distinct development task after A produces B
- **THEN** the recorded executing artifact matches the accepted B and each transition links its source, diff, checks, build identity, launch and review
- **AND** a fresh C demonstrates both improvements with the user's earlier work preserved
- **AND** a claim of improving development itself additionally demonstrates use of the changed development tool on a fresh case

#### Scenario: The operator supplies a missing step

- **WHEN** an operator patches the candidate, another coding agent repairs it or A completes B's failed task
- **THEN** the attempt remains recorded and cannot qualify the chain
- **AND** human decisions, independent review, toolchains, CI and model inference are recorded separately from implementation assistance

### Requirement: Self-hosting preserves independent control and recovery

Qualification SHALL demonstrate that the candidate cannot expand its grants,
weaken its own acceptance checks, authorize its own promotion or disable the
only working recovery path. The user SHALL retain control of activation.

#### Scenario: Candidate fails at handover

- **WHEN** a candidate fails before or after switching and inference is unavailable
- **THEN** an independent path restores a working predecessor with one writer and preserves newer data, incompatible definitions and failure evidence for reconciliation
- **AND** completed effects are not replayed and actions dependent on unknown outcomes remain blocked

#### Scenario: The conditions of acceptance change

- **WHEN** the tested artifact changes, a required grant is revoked or a candidate attempts to change the independent criteria
- **THEN** promotion stops and the previous acceptance evidence cannot authorize the changed operation
