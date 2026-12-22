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
