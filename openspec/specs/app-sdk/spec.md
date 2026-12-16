# app-sdk Specification

## Purpose

Define the thin aP client, local app exports and lifecycle of an app-owned Host.

## Requirements

### Requirement: Lightweight `alan-app-sdk` crate depends only on `alan-ap`
`crates/app-sdk` (`alan-app-sdk`) SHALL depend only on `alan-ap` among Alan workspace crates, with zero normal dependencies on `alan-kernel`, `alan-agent-engine`, `alan-llm`, `alan-os-host`, `alan-service-manager`, `alan-shell`, `alan-agent-protocol`, or `alan-terminal-ui`.

#### Scenario: Architecture gate verifies `alan-app-sdk` dependency isolation
- **WHEN** `scripts/check-rust-architecture.sh` inspects `alan-app-sdk`
- **THEN** its sole direct Alan-crate normal dependency is `alan-ap`

### Requirement: App-as-FileServer Unix socket export with peer UID verification
`alan-app-sdk` SHALL provide `serve_fileserver_unix(socket_path, server)` returning an `ExportServerHandle` that serves any `Arc<dyn alan_ap::FileServer>` over a private (`0o600`) local Unix domain socket using framed `aP`, rejects foreign peer UIDs, and removes the socket file on shutdown or drop.

#### Scenario: Exported FileServer serves aP operations over a local Unix socket
- **WHEN** an app exports an `Arc<dyn alan_ap::FileServer>` via `serve_fileserver_unix` and a same-UID `alan_ap::ImportedFileServer` connects
- **THEN** `walk`, `open`, `read`, `write`, `stat`, and `clunk` succeed over the Unix socket
- **AND** dropping or shutting down `ExportServerHandle` removes the socket file cleanly

### Requirement: Priority-ordered `alan` binary discovery and lifecycle-bound `AlanRuntime`
`alan-app-sdk` SHALL provide `discover_alan_binary` (explicit -> `ALAN_BIN` -> `~/.local/bin/alan` -> `PATH` -> bundled fallback) and `AlanRuntime` spawning a stdin-pipe-bound foreground `alan host serve` child process, attaching over `namespace.ap.sock` via `AttachClient`, and streaming events through `AppEventStream`.

#### Scenario: Binary discovery prefers system compatible `alan` before bundled fallback
- **WHEN** both a system `alan` binary and a bundled `Contents/Resources/bin/alan` fallback exist and no explicit or `ALAN_BIN` override is set
- **THEN** `discover_alan_binary` selects the system `alan` binary
- **AND** when no system `alan` is present, it falls back to the bundled binary

#### Scenario: AlanRuntime shuts down hosted child cleanly when closed or dropped
- **WHEN** a caller spawns `AlanRuntime` and subsequently calls `shutdown().await` or drops the handle
- **THEN** closing the child stdin pipe causes `alan host serve` to checkpoint and exit cleanly without leaving an ambient background daemon

### Requirement: `alan host serve` isolates per-app state while sharing global credentials
`alan host serve` SHALL accept `--app-id <APP_ID>`, `--state-dir <DIR>`, and `--definition <DIR>`. Isolated app state SHALL store `memfs`, rollouts, checkpoints, and metadata under the app state root while sharing global `Connection Service` profiles and `Host Store` credentials.

#### Scenario: Isolated app state shares global credentials without polluting global memory
- **WHEN** `alan host serve` starts with `--app-id <id>` or `--state-dir <dir>` and optional `--definition <def-dir>`
- **THEN** `memfs`, rollouts, and checkpoints reside strictly inside the app state root
- **AND** `Connection Service` profiles and `Host Store` credentials resolve from the shared global stores

### Requirement: `alan host serve` mounts app-exported `aP` Unix sockets fail-closed
`alan host serve` SHALL accept repeatable `--mount <NS_PATH>=<UNIX_SOCK>[:ro|:rw]`, verify `peer_uid == current_uid` on each socket, reject reserved `/mnt/*` paths fail-closed, and mount the imported `FileServer` at `<NS_PATH>` with `ReadOnly` (default) or `ReadWrite` access.

#### Scenario: Vertical app mounts its domain FileServer and reserved paths fail closed
- **WHEN** `alan host serve` starts with `--mount /mnt/my-app=<sock>:rw`
- **THEN** attached `AlanAppClient` and Agent Processes can read and write `/mnt/my-app/...` over `aP`
- **AND** attempting to mount a reserved path such as `/mnt/mem` or `/mnt/connections` fails closed before boot
