## MODIFIED Requirements

### Requirement: Desktop discloses client scope and attention
The desktop SHALL automatically host or attach to the user's canonical `alan9`
instance on launch, while exposing explicit selection for any `--isolated` or
other live instances, pending decisions, and source-backed evidence without
requiring a permanent inspector. Quick Open SHALL preserve all approval gates.

#### Scenario: Live companion lists instances but attaches only on explicit selection
- **WHEN** `Alan.app` scans for running instances beyond the user's canonical `alan9` instance
- **THEN** it automatically attaches to the canonical instance when live and ready, while listing `--isolated` or other runtime directories whose `host.json` is owned by the user, private (`0600`), `ready`, protocol ≥ 4, and backed by a live pid without attaching to them until the user selects one (or passes `--attach <runtime-dir>`)
- **AND** an attached view keeps `alan9` X-Ray collapsed by default, cites namespace source paths (never host backing paths), and treats `alan attach…` as a copyable command without spawning a host or terminal

#### Scenario: Needs You separates human decisions from Inbox and keeps unavailable panels distinct
- **WHEN** `Alan.app` renders pending `requests/*`, `inbox/*` digests, and disconnected or unbacked projections
- **THEN** human approval requests stay separated from passive `Inbox` digests, disconnected projects or missing owner contracts render explicit unavailable/read-only state rather than synthetic zeroes or fake write actions, and credential secrets are never displayed or logged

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
