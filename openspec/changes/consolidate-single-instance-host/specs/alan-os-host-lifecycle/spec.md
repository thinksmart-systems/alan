## MODIFIED Requirements

### Requirement: Each foreground invocation owns its alan9 instance
Each host user/channel SHALL run at most one canonical `alan9` instance bound
to a well-known local `aP` runtime directory (`namespace.ap.sock` + single-owner
`host.lock`) unless `--isolated` or a custom `ALAN_INSTANCE_RUNTIME_DIR` is
specified. Projects and Workstreams SHALL remain isolated via per-Process
namespaces, explicit Host Mount Grants, and OS sandbox confinement with no
God Root or implicit cross-project mounts. Closing a non-owning client SHALL
only detach.

#### Scenario: Two terminal sessions start Alan
- **WHEN** two terminal sessions start `alan` for the same user without `--isolated` or a custom `ALAN_INSTANCE_RUNTIME_DIR`
- **THEN** the first session owns the canonical `alan9` instance and the second attaches to the canonical `namespace.ap.sock` under `AgentActorView::Client`
- **AND** exiting the non-owning attached session detaches without stopping the canonical instance

#### Scenario: Two invocations select the same runtime directory
- **WHEN** two invocations explicitly request host ownership of the same runtime directory
- **THEN** only one invocation acquires `host.lock` as owner
- **AND** the other either attaches as a non-owning client (for default attach-first flows) or fails to acquire ownership (for explicit host-boot flows)

#### Scenario: Terminal host retains a process
- **WHEN** a terminal host such as tmux detaches a view while retaining the Alan process
- **THEN** that process stays alive under its existing lifetime
- **AND** terminal-host identifiers grant neither Alan identity nor authority

#### Scenario: Two projects inside the canonical instance remain isolated
- **WHEN** two Workstreams for different projects run concurrently inside the canonical `alan9` instance
- **THEN** each Workstream receives only its explicitly granted Host Mounts and OS sandbox posture
- **AND** neither Workstream nor `/agent/root` gains implicit access to the other project's files or credentials

#### Scenario: Explicit isolated invocation boots an independent foreground host
- **WHEN** a caller starts `alan --isolated` or passes a unique `ALAN_INSTANCE_RUNTIME_DIR`
- **THEN** it boots an independent foreground `alan9` instance that does not contend for or attach to the canonical socket
- **AND** exiting that invocation shuts down only the isolated instance

### Requirement: Host restart creates a new boot identity
Every host-owning boot (canonical or `--isolated`) SHALL create a fresh boot
identity, Process table, and Root Agent Process without deserializing live
Process state or replaying unknown effects. Non-owning attach-first clients
SHALL attach to the live canonical boot without creating a second boot
identity. Durable recovery SHALL require an explicitly selected record with
revalidated current authority and paused pending work.

#### Scenario: A Process reference belongs to another boot
- **WHEN** a client presents a reference with a different instance boot identity
- **THEN** Alan rejects it even if the PID has been reused

#### Scenario: A new invocation starts
- **WHEN** the user starts a new host-owning invocation without explicitly selecting recovery (or starts an attach-first client when the canonical instance is already live)
- **THEN** a fresh host boot creates a new boot identity without resuming a prior rollout, while an attach-first client binds to the existing live canonical instance under `AgentActorView::Client` without creating a second host

#### Scenario: User selects durable recovery
- **WHEN** the user explicitly selects valid durable execution evidence
- **THEN** it is interpreted by the existing recovery owners in a fresh instance or scoped Workstream
- **AND** reliable pending work is exposed paused with current access revalidated

#### Scenario: User selects missing or invalid recovery evidence
- **WHEN** the user explicitly selects a missing or invalid durable recovery record
- **THEN** recovery fails with a diagnostic rather than starting fresh execution

### Requirement: Foreground exit checkpoints active workstreams without spawning a background daemon
Actual exit of a host-owning `alan` process (canonical or `--isolated`) SHALL
quiesce active in-instance workstreams, flush durable checkpoints, and shut
down its owned children without launching an ambient replacement daemon. Exit
of a non-owning attached client (`alan`, `alan mcp-serve`, `alan rpc`, or
non-owning `Alan.app`) SHALL only detach and leave the canonical host running.

#### Scenario: Normal foreground exit flushes checkpoints and stops children
- **WHEN** the user exits a host-owning `alan` instance while workstreams are active or idle
- **THEN** Alan persists durable checkpoints for active `persistent` workstreams and stops all owned child Agent Processes
- **AND** no unrequested background Alan daemon continues running after host exit

#### Scenario: Terminal-host detach retains live foreground instance
- **WHEN** a terminal multiplexer such as tmux detaches a view while keeping the native host-owning `alan` process alive
- **THEN** active in-instance workstreams continue running under that host process without spawning a separate daemon

#### Scenario: Non-owning client exit detaches without stopping canonical workstreams
- **WHEN** a non-owning attached client (`alan`, `alan mcp-serve`, `alan rpc`, or non-owning `Alan.app`) exits while workstreams are running in the canonical instance
- **THEN** the client disconnects cleanly without stopping the canonical host or its active workstreams
