## ADDED Requirements

### Requirement: Alan.app hosts or attaches to the canonical single instance and surfaces external work live
`Alan.app` SHALL host the canonical `alan9` instance when none is running, or
attach to the live canonical instance as a non-owning client when already
running, instead of spawning a separate `alan host serve` child per project.
All Workstreams created inside the canonical instance—including those delegated
by external `alan mcp-serve` or `alan rpc` clients—SHALL appear live in
`Alan.app` with their delegation state, human-only Yield prompts, and ADR-0071
Takeover and Hand-back controls.

#### Scenario: Opening multiple projects reuses the single canonical host
- **WHEN** a user opens two different projects in `Alan.app`
- **THEN** `Alan.app` creates or resumes two isolated Workstreams inside the single canonical `alan9` instance
- **AND** no second `alan host serve` process is spawned

#### Scenario: Externally delegated Workstream is immediately supervisable in Alan.app
- **WHEN** an external agent starts a task via `alan mcp-serve` against the canonical instance
- **THEN** the Workstream appears live in `Alan.app` with its external delegation badge and real-time activity
- **AND** the user can approve human-only Yields or invoke Takeover and Hand-back directly from `Alan.app`
