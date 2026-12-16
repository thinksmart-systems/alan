# App-as-FileServer and Thin `aP` Client (`alan-app-sdk`) Replacing In-Process `EmbeddedAlan`

Implemented in #1333. See the [SDK contract](../../openspec/specs/app-sdk/spec.md).
Refines [ADR-0024](0024-plan9-kernel-model.md),
[ADR-0045](0045-local-hosts-attach-over-ap-unix-sockets.md),
[ADR-0047](0047-closing-an-agent-view-only-detaches.md),
[ADR-0051](0051-connection-service-owns-profiles-host-adapters-own-secrets.md),
[ADR-0056](0056-bare-alan-attaches-to-root-agent.md),
[ADR-0063](0063-actor-fileserver-multi-writer-and-event-supervision.md),
[ADR-0064](0064-file-tree-native-alan-gui-direction.md), and
[ADR-0066](0066-file-native-external-control-plane.md).
Amends [ADR-0064](0064-file-tree-native-alan-gui-direction.md) §4 (Coexistence with Vertical Alan Apps).

## Context

Vertical Alan Apps (`M3`, `Cadio`, `Slowpage`) initially integrated Alan by linking `alan-os-host` and `EmbeddedAlan` directly into their Rust binaries. While convenient for early prototyping, in-process linking creates severe structural coupling that contradicts Plan 9 and `alan9` principles:

1. **Dependency & build graph explosion**: Linking `alan-os-host` pulls `alan-kernel`, `alan-agent-engine`, `alan-llm`, `alan-service-manager`, `alan-tools`, `reqwest`, `tree-sitter`, and provider stacks into every vertical app's Cargo graph. Every Alan engine or provider upgrade forces recompiling and re-shipping every app.
2. **Broken identity and state boundaries**: `EmbeddedAlan`'s `StorageMode::Isolated` forces apps either to duplicate login/API keys or to wire custom `LlmClientFactory` plumbing, while risking accidental memory/rollout cross-pollution if shared.
3. **Opaque single-process island**: An in-process `EmbeddedAlan` cannot be inspected symmetrically from an ordinary terminal via `alan attach` or `alan ns`, nor can another `alan9` instance mount the vertical app's domain tree over `aP`.

Plan 9 solves this cleanly with bidirectional file-server decoupling: every app exports its domain as a `FileServer`, and attaches to an `alan9` instance over a local `aP` Unix socket.

## Decisions

### 1. Shared Identity, Isolated App State

Vertical apps share user identity and LLM credentials while isolating durable app execution state:

- **Shared Identity**: Global `Connection Service` (`System Store/services/connections/connections.toml`) and `Host Store` (`Host Store/credentials` and `Host Store/auth.json`) are shared across `alan` and all vertical apps (`ADR-0051`). Users authenticate or add an API key once (`alan connection login` / `alan connection add`) and every vertical app inherits it automatically.
- **Isolated App State**: Per-app `memfs`, rollouts, checkpoints, cache, tmp, metadata, projects, workspaces, and reified-mounts live in an isolated per-app state root:
  - `alan host serve --app-id <app-id>` resolves durable state to `<global System Store>/apps/<app-id>/`.
  - `alan host serve --state-dir <dir>` binds durable state directly to an explicit absolute app-owned directory.
  - App memory never pollutes the user's global `memfs` by default, while remaining explicitly mountable cross-app over `aP` when desired.

### 2. Bidirectional Decoupling: `alan-app-sdk` (`Export` + `Attach`)

Introduce a lightweight crate `crates/app-sdk` (`alan-app-sdk`) that depends **ONLY on `alan-ap`** among Alan crates (zero dependencies on `alan-kernel`, `alan-agent-engine`, `alan-llm`, `alan-os-host`, `alan-service-manager`, `alan-shell`, `alan-agent-protocol`, or `alan-terminal-ui`):

- **Export side (`serve_fileserver_unix`)**: Serves any app-owned `Arc<dyn alan_ap::FileServer>` over a private local Unix domain socket (`0o600`, `<app>.ap.sock`) with `peer_uid == current_uid` verification, speaking raw framed `aP` (`alan_ap::export_file_server`). Drop-safe `ExportServerHandle` cleans up the listener task and socket file on shutdown or drop.
- **Attach side (`AlanRuntime` & `AlanAppClient`)**:
  - **Binary discovery (`discover_alan_binary`)**: Resolves the `alan` executable in priority order: explicit override -> `ALAN_BIN` env -> system compatible `alan` (`~/.local/bin/alan`, then `PATH`) -> app-bundled fallback (`Contents/Resources/bin/alan`).
  - **Lifecycle-bound foreground child (`AlanRuntime`)**: Spawns `alan host serve` with piped stdin (closing stdin or dropping `AlanRuntime` triggers graceful checkpoint & shutdown; zero ambient `aland` daemon), passing `--app-id` / `--state-dir`, `--definition <dir>`, `--no-auto-mount` (default for vertical apps), and repeatable `--mount <ns-path>=<unix-sock>[:ro|:rw]`. Reads the single LF-terminated `instance_ready` JSON event from stdout.
  - **Thin `aP` client (`AlanAppClient` & `AppEventStream`)**: Connects to `namespace.ap.sock` using the `AttachClient` handshake (`AgentActorView::Client` write bounds) and `alan_ap::ImportedFileServer`. Provides ergonomic `submit_text`, `submit_text_with_schema`, `submit_steer`, `write_ctl`, `write_ctl_correlated`, `interrupt`, `respond_request`, `read_file`, `write_file`, `list_dir`, and streaming `AppEventStream` decoding (`TextDelta`, `ThinkingDelta`, `ToolStarted`/`ToolProgress`/`ToolFinished`, `PendingRequest`, `YieldResolved`, `Error`, `TurnFinished`, `AgentSettled`, `ControlResult`).

### 3. `alan host serve` App-Integration Flags

Extend `alan host serve` (backwards-compatibly) with:

- `--app-id <APP_ID>`: Isolates durable state under `<System Store>/apps/<APP_ID>/` while sharing global `Connection Service` and `Host Store`.
- `--state-dir <DIR>`: Explicit isolated durable state root while sharing global `Connection Service` and `Host Store`.
- `--mount <NS_PATH>=<UNIX_SOCK>[:ro|:rw]` (repeatable): Connects to an app-exported `aP` Unix socket (verifying `peer_uid == current_uid`), wraps it in `alan_ap::ImportedFileServer`, and mounts it into the instance's root namespace under a non-reserved `/mnt/<name>` path with `Access::ReadOnly` (default) or `Access::ReadWrite`.
- `--definition <DIR>`: Snapshots an explicit Agent Definition directory (`agent.toml`, `persona/`, `skills/`, `policy.yaml`) into `/lib/agents/root`.

### 4. `EmbeddedAlan` Disposition

In-process `EmbeddedAlan` (`crates/os-host/src/embed`) is **officially deprecated for vertical app integration**. It is retained strictly as an internal `alan` in-memory test harness so `alan-os-host` and `alan` tests can exercise `ServiceManager` and `Agent Execution Engine` deterministically without spawning child processes.

## Explicit Non-Goals

- **No ambient background `aland` daemon**: Vertical apps own the foreground `alan host serve` child lifetime via stdin pipe (`ADR-0056`, `ADR-0064`).
- **No side-channel JSON-RPC/HTTP bridge between apps and Alan**: All domain exposure and agent steering flow strictly over `aP` Unix sockets (`ADR-0045`, `ADR-0063`).
- **No implicit Host filesystem grants**: Vertical apps default to `--no-auto-mount`; any Host directory access requires explicit Host Mount authorization.

## Alternatives Considered

- **Keep `EmbeddedAlan` with thinner Cargo feature flags**: Rejected; still couples every vertical app's build graph, release cadence, and memory space to `alan-agent-engine` and `alan-llm`, and prevents symmetric terminal `alan attach` inspection.
- **Route vertical apps through `alan rpc` (stdin/stdout JSONL) only**: Rejected as the sole integration seam; `alan rpc` does not allow the app to export its own live domain `FileServer` into the Agent's `/mnt/<app>` namespace over `aP`, whereas `alan-app-sdk` provides both `Export` (`/mnt/<app>`) and `Attach` (`/agent/root`) symmetrically over `aP`.

## References

- [ADR-0045: Local Hosts Attach Over aP Unix Sockets](0045-local-hosts-attach-over-ap-unix-sockets.md)
- [ADR-0051: Connection Service Owns Profiles, Host Adapters Own Secrets](0051-connection-service-owns-profiles-host-adapters-own-secrets.md)
- [ADR-0063: Actor-Isolated FileServers, Multi-Writer Boundaries, and Event-Driven Process Supervision](0063-actor-fileserver-multi-writer-and-event-supervision.md)
- [ADR-0064: File-Tree-Native Alan GUI Direction](0064-file-tree-native-alan-gui-direction.md)
- [ADR-0066: File-Native External Control Plane](0066-file-native-external-control-plane.md)
- [OpenSpec change `replace-embedded-alan-with-app-sdk`](../../openspec/changes/archive/2026-12-16-replace-embedded-alan-with-app-sdk/proposal.md)
