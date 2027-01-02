## MODIFIED Requirements

### Requirement: Shared aP client facade, headless foreground host, symmetric attach, and ns CLI
`EmbedEventStream::open` and `RootAgentClient` helpers SHALL operate over any `alan_shell::Shell`.
`alan host serve` SHALL run a foreground `AlanOsHost` exposing `namespace.ap.sock` until stdin EOF or termination signal.
`alan attach [--agent <path>]` SHALL attach as a non-owning `AgentActorView::Client`, and `alan ns` SHALL execute file-native operations against an explicitly targeted instance.
An optional read-only NFS view SHALL require verified access throughout its lifetime.

#### Scenario: Headless foreground host exposes socket and optional read-only NFS view
- **WHEN** a caller starts `alan host serve --reify-ro <dir>` with a verified macOS adapter
- **THEN** the foreground process serves `namespace.ap.sock` under the instance runtime directory and mounts read-only `/agent`, `/proc`, `/mnt`, and `/srv` views under `<dir>` without a TUI
- **AND** closing stdin or sending `SIGINT` or `SIGTERM` tears down only the instance's own mounts and foreground instance

#### Scenario: No verified local adapter is available
- **WHEN** a Host, RPC, MCP or namespace client requests a projection without a supported private adapter or an acceptable private target
- **THEN** the request fails with an explanation before publishing a listener or changing the requested mount directory
- **AND** a supported adapter verifies each local peer before serving any request and rejects unverifiable peers
- **AND** a failed mount or unverifiable kernel mount identity never yields a usable handle or a TCP fallback
- **AND** the Host accepts neither a loopback address nor a self-reported UID as proof of access
- **AND** restart and shutdown leave projections with unproven ownership untouched
- **AND** ordinary aP attachment without a projection remains available

#### Scenario: Symmetric non-owning attach disconnects without stopping host
- **WHEN** a user runs `alan attach --agent /agent/root` against a live `ALAN_INSTANCE_RUNTIME_DIR` and then quits the attached TUI
- **THEN** the attachment connects via `AttachClient` under `AgentActorView::Client` and disconnecting leaves the hosted `AlanOsHost` and its running Agent Processes alive

#### Scenario: Namespace CLI respects AgentActorView::Client write bounds
- **WHEN** a caller invokes `alan ns write` against an engine-owned path such as `io/output` or `machine/tape`
- **THEN** `AgentActorView::Client` denies the open with `ErrorCode::NoAccess` while permitting `alan ns submit`, `alan ns respond`, and `alan ns ctl`
