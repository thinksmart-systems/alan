# Proposal

## Why

Vertical Alan Apps (`M3`, `Cadio`, `Slowpage`) previously integrated Alan by linking `alan-os-host` and `EmbeddedAlan` in-process, pulling `alan-kernel`, `alan-agent-engine`, `alan-llm`, `alan-service-manager`, and provider stacks into every app's build graph, fragmenting user identity/credentials, and preventing symmetric `alan attach` inspection or cross-app `aP` mounting. Replacing in-process linking with Plan 9 / `alan9`-native bidirectional decoupling lets vertical apps export their domain as a local `aP` `FileServer` and attach to a lifecycle-bound `alan host serve` child process with shared global credentials and isolated per-app state.

## What Changes

- **New lightweight crate `crates/app-sdk` (`alan-app-sdk`)**: Depends ONLY on `alan-ap` among Alan crates (zero `alan-kernel`, `alan-agent-engine`, `alan-llm`, `alan-os-host`, or `alan-service-manager` dependencies). Provides:
  - `export::serve_fileserver_unix` (`ExportServerHandle`) to serve any `Arc<dyn alan_ap::FileServer>` over a private Unix domain socket with `peer_uid == current_uid` verification.
  - `discovery::discover_alan_binary` resolving `alan` in priority order: explicit override -> `ALAN_BIN` -> system compatible (`~/.local/bin/alan`, `PATH`) -> bundled fallback (`Contents/Resources/bin/alan`).
  - `ap_client::ApClient` & `ApTail` over `alan-ap` (`ImportedFileServer`).
  - `runtime::AlanRuntime` & `AlanAppClient` managing lifecycle-bound foreground `alan host serve` child processes (stdin-pipe bound, zero ambient `aland` daemon) and `AttachClient` (`AgentActorView::Client`) connections.
  - `events::AppEventStream` & `AppEvent` decoding streaming events from `io/output`, `actions/events`, `requests/events`, and `machine/ui/events`.
- **`alan host serve` CLI flags**: Add `--app-id <APP_ID>`, `--state-dir <DIR>`, `--mount <NS_PATH>=<UNIX_SOCK>[:ro|:rw]` (repeatable, non-reserved `/mnt/<name>` with peer UID verification), and `--definition <DIR>`, sharing global `Connection Service` + `Host Store` while isolating per-app `memfs`, rollouts, checkpoints, and metadata.
- **`EmbeddedAlan` disposition**: Officially deprecate in-process `EmbeddedAlan` for vertical app integration in ADR-0069 and OpenSpec, retaining it strictly as an internal `alan` in-memory test harness.

## Capabilities

### New Capabilities

- `app-sdk`: Lightweight `alan-app-sdk` crate (`Export` Unix socket `FileServer` + `Attach` lifecycle-bound `alan host serve` client) and `alan host serve` per-app state isolation (`--app-id`, `--state-dir`), external `aP` socket mounting (`--mount`), and `--definition` flags.

### Modified Capabilities

- `embed-alan-runtime`: Mark in-process `EmbeddedAlan` as deprecated for vertical app integration and retained strictly as an internal in-memory test harness in favor of `app-sdk`.

## Impact

- Records [ADR-0069](../../../../docs/adr/0069-app-fileserver-and-thin-ap-client.md).
- Updates workspace `Cargo.toml`, `scripts/rust-dependency-baseline.txt`, and `scripts/check-rust-architecture.sh` to admit `alan-app-sdk|alan-ap` while keeping all other Alan-crate dependency ratchets intact.
- Preserves zero-daemon foreground lifecycle (`ADR-0056`, `ADR-0064`), `AgentActorView::Client` write boundaries (`ADR-0063`), and shared `Connection Service` / `Host Store` credential ownership (`ADR-0051`).
