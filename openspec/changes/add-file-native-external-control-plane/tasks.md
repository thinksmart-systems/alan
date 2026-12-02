# Tasks

## 1. Slice 0: Specs, ADR & Reference Client
- [x] 1.1 Author `docs/adr/0066-file-native-external-control-plane.md` capturing the 4-layer architecture, Pi RPC vs `alan9` comparison, and explicit non-goals.
- [x] 1.2 Author OpenSpec change `openspec/changes/add-file-native-external-control-plane/` (`proposal.md`, `design.md`, `tasks.md`, `specs/external-control-plane/spec.md`) and validate with `just openspec-check`.
- [x] 1.3 Implement LF-only `scripts/external-control/alan_rpc_client.py` and mock-subprocess `scripts/external-control/test_alan_rpc_client.py` (`unittest`).
- [x] 1.4 Author `.agents/skills/alan-external-control/SKILL.md` for external orchestrators.

## 2. Slice 1: Quiescence, `ctl-v1` Correlation & Shared `aP` Event Projection
- [x] 2.1 Add `UiEvent::AgentSettled` and `UiEvent::ControlResult` with serde round-trip tests in `crates/agent-protocol/src/ui_surface.rs`.
- [x] 2.2 Implement `ctl-v1` envelope handling (rejecting `unsafe-host-account` fail-closed), `UiEvent::ControlResult` emission, and idle `UiEvent::AgentSettled` emission in `crates/agent-engine/src/runtime/`, and update `MACHINE_CTL_HELP` in `crates/agentfs/src/lib.rs`.
- [x] 2.3 Export `EmbedEventStream::open` (`pub`), add `EmbedEvent::{AgentSettled, ControlResult, YieldResolved}`, and add `RootAgentClient` helpers (`submit_input`, `write_ctl`, `write_ctl_correlated`, `read_file`, `list_dir`) in `crates/os-host` while keeping all `.rs` files <= 1000 lines.
- [x] 2.4 Wire `StdioTaskOptions.response_schema`, `JsonStreamEvent::{YieldRequested, AgentSettled}`, and `YIELD_EXIT_CODE` (`42`) in `crates/tui/src/file_backed/stdio_json.rs` plus exhaustive `UiEvent` arms across `crates/tui`.

## 3. Slice 2: Headless Host, Symmetric Attach, `alan ns`, and `--schema` CLI
- [x] 3.1 Implement `alan host serve [--reify-ro <dir>]` in `crates/alan` managing foreground `AlanOsHost` lifecycle, `namespace.ap.sock`, and optional macOS NFS read-only reification.
- [x] 3.2 Implement symmetric non-owning `alan attach [--agent <path>]` in `crates/alan` over `AttachClient` (`AgentActorView::Client`).
- [x] 3.3 Implement `alan ns {ls,cat,tail,write,submit,respond,ctl}` in `crates/alan` and wire `--schema` into `alan -p --json`.

## 4. Slice 3: Strict LF-Only `alan rpc` & Pure-Rust `alan mcp-serve`
- [x] 4.1 Implement `alan rpc [--attach]` in `crates/alan` with strict `0x0A` LF-only JSONL framing (`U+2028`/`U+2029` escaped), optional `id` correlation, all 19 control/query commands, fail-closed `set_trust_posture`, and clean stderr-only diagnostics.
- [x] 4.2 Implement pure-Rust JSON-RPC 2.0 `alan mcp-serve [--attach]` in `crates/alan` exposing the 7 coarse-grained tools (`alan_start`, `alan_submit`, `alan_wait`, `alan_respond_yield`, `alan_control`, `alan_inspect`, `alan_stop`) and `alan://` read-only resources.

## 5. Slice 4: Verification, PR Review & Archive Readiness
- [x] 5.1 Run targeted unit and integration tests across `alan-agent-protocol`, `alan-agentfs`, `alan-agent-engine`, `alan-os-host`, `alan-terminal-ui`, and `alan`, plus `scripts/external-control/test_alan_rpc_client.py`.
- [x] 5.2 Run `just openspec-check`, `./scripts/check-rust-source-size.sh`, `just quality`, and `cargo test --workspace`.
- [ ] 5.3 Complete PR review on `feat/external-control-plane` confirming File-Tree-Native, foreground lifetime, fail-closed trust, and LF-only framing invariants.
- [ ] 5.4 Archive readiness: after PR merge, sync `openspec/changes/add-file-native-external-control-plane/specs/external-control-plane/spec.md` into `openspec/specs/external-control-plane/spec.md` and move the change to `openspec/changes/archive/YYYY-MM-DD-add-file-native-external-control-plane/`.
