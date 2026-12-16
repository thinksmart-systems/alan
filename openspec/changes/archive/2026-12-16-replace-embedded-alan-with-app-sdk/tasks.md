# Tasks

## 1. Architecture & Specification
- [x] Author [ADR-0069](../../../../docs/adr/0069-app-fileserver-and-thin-ap-client.md) documenting shared identity, isolated app state, `alan-app-sdk` bidirectional `aP` decoupling, and `EmbeddedAlan` deprecation.
- [x] Create OpenSpec change `replace-embedded-alan-with-app-sdk` (`proposal.md`, `design.md`, `tasks.md`, `specs/app-sdk/spec.md`, `specs/embed-alan-runtime/spec.md`) and verify `just openspec-check`.

## 2. Thin `alan-app-sdk` Crate (`crates/app-sdk`)
- [x] Add `crates/app-sdk` (`alan-app-sdk`) to workspace `Cargo.toml`, depending ONLY on `alan-ap` among Alan crates; update `scripts/rust-dependency-baseline.txt` and `scripts/check-rust-architecture.sh`.
- [x] Implement `export::serve_fileserver_unix` and `ExportServerHandle` with `0o600` socket permissions, `peer_uid == current_uid` enforcement, and clean shutdown/drop unlink.
- [x] Implement `discovery::discover_alan_binary` (explicit -> `ALAN_BIN` -> `~/.local/bin/alan` -> `PATH` -> bundled fallback).
- [x] Implement `ap_client::ApClient` and `ApTail` over `Arc<dyn alan_ap::FileServer>`.
- [x] Implement `events::AppEvent` and `AppEventStream` decoding `io/output`, `actions/events`, `requests/events`, and `machine/ui/events`.
- [x] Implement `runtime::AlanRuntime`, `AlanRuntimeConfig`, `AlanAppClient`, `ExternalMountSpec`, and `MountAccess`.
- [x] Add unit tests and Unix-socket integration tests for `alan-app-sdk`.

## 3. `alan host serve` App-Integration Flags (`crates/os-host`, `crates/alan`)
- [x] Add `SystemStorePaths::app_state` and `HostBootConfig` support for isolated app state root (sharing global `Connection Service` + `Host Store`), `--definition` override, and external `aP` namespace mounts.
- [x] Add `--app-id`, `--state-dir`, `--mount <NS_PATH>=<UNIX_SOCK>[:ro|:rw]`, and `--definition <DIR>` to `HostServeArgs` in `crates/alan/src/cli/host_serve.rs` with peer UID verification on external mount sockets.
- [x] Mark `EmbeddedAlan` doc-comments in `crates/os-host/src/embed/mod.rs` as deprecated for vertical app integration (internal test harness only).
- [x] Add integration tests verifying `alan host serve` with `--state-dir`, `--app-id`, `--definition`, and `--mount` connected to an `alan-app-sdk` exported `FileServer` and driven by `AlanAppClient`.

## 4. Verification
- [x] Run `just openspec-check`, `just fmt`, targeted `cargo test`, `scripts/check-rust-architecture.sh`, `scripts/check-rust-source-size.sh`, and `just quality`.
- [x] Verify [#1333](https://github.com/thinksmart-systems/alan/pull/1333) merged as `bb877e99`, with review threads resolved. Sync app-sdk and embed-alan-runtime, then archive. This covers the SDK and Host boundary, not downstream application migrations.
