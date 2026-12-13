# Tasks

> **ADR-0068 scope** · This change owns semantic controls and viewport isolation.
> The original workbench milestones below record earlier designs. The current delta
> supersedes conflicting layout, version and execution assumptions. Checked tasks
> alone do not establish delivery. See [verification](verification.md) for the merged work and its limits.

## Phase 1: `agent_bridge` + `control_ipc` (`AgentRegistry`, Dual-Tier IPC & Guardrails)

- [x] 1.1 Add `nsh-ui-agent`, `nsh-ui-behaviors`, and `nsh-ui-nsh` (`nsh-ui-sdk` `v0.9.0`) dependencies to `apps/alan-gui/Cargo.toml` and update `apps/alan-gui/Cargo.lock` without modifying root `Cargo.toml` or `crates/`.
- [x] 1.2 Create `apps/alan-gui/src/agent_bridge.rs` defining canonical `nsh-agent/0.3` control IDs (`alan.rack.*`, `alan.stage.*`, `alan.inspector.*`, `alan.settings.*`, `alan.composer.*`, `alan.yield.*`, `alan.session.focus`, and `alan.viewport.*`), `install_agent_bridge(store)` calling `use_agent_root()`, and read-only `alan.session.focus` (`use_status_parts`) exposing `project_key`, `runtime_dir`, `agent_path`, `boot_id`, and `link_state`.
- [x] 1.3 Route kernel-mutating and privilege-changing controls (`alan.yield.approve`, `alan.yield.deny`, `alan.yield.answer`, `alan.stage.rollback`, `alan.composer.submit`, `alan.mount.*`, `alan.settings.posture`, `alan.settings.mcp`) strictly through `Alan.app`'s existing `aP` / Host Command Plane handlers (`worker::Intent`, `host_runner`, `cli_bridge`), attach `confirm` descriptors, enforce `fail_closed_confirm_policy()` two-phase HMAC `confirmToken`, and mark secret inputs (`secret: true`) so values redact to `nsh_ui_agent::REDACTED` (`[redacted]`).
- [x] 1.4 Create `apps/alan-gui/src/control_ipc.rs` implementing Channel A (`control.sock` + `app.json` with `0o600` permissions, `0o700` parent directory, same-UID peer checks, live-PID/non-socket refusal, `(dev, ino)`-verified exit cleanup, `ALAN_GUI_CONTROL_IPC=0` opt-out, `ALAN_GUI_CONTROL_SOCKET` override, and bounded 1 MiB NDJSON engine-thread dispatch + `observe`/`unobserve`).
- [x] 1.5 Implement Channel B (`viewport.sock` + `ALAN_GUI_VIEWPORT_SOCKET` override) and single choke-point `dispatch_viewport_ipc_request` inside `apps/alan-gui/src/control_ipc.rs`, strictly filtering `snapshot`, `query`, and `observe` to `{alan.session.focus, alan.viewport.*}` and enforcing `AllowDecision::Allow` solely for allowlisted `alan.viewport.*` presentation controls (`stage_tab`, `rack_layout`, `bay_open`, `bay_pinned`, `inspector_open`, `inspector_tab`, `diff_file`, `tape_frame`, `composer_draft` prefill-only, `notice`) while returning `AllowDecision::Deny` for every non-viewport control; document the `aP`-native viewport hint ingestion hook routing through `dispatch_viewport_ipc_request`.
- [x] 1.6 Wire `install_agent_bridge(store)` and `control_ipc::start_control_servers(store)` into `apps/alan-gui/src/lib.rs`, and add unit tests covering `app.json` lifecycle, `0o600` socket contract, `ALAN_GUI_CONTROL_IPC=0` opt-out, `confirmToken` two-phase enforcement, `REDACTED` masking, and negative Channel B `AllowDecision::Deny` / filter tests.

## Phase 2: Headless Parts & Behaviors Migration (Zero Visual Regression)

- [x] 2.1 Migrate tab and selector groups in owning views (`canvas.rs`, `inspector.rs`, `tape_view.rs`, `rail.rs`, `settings/`) to `use_tabs_parts` (`StageTab`, `DrawerTab`, `SettingsTab`, `Tape` filter) and `use_select_parts` (`RackLayout`, `StyleEdition`, isolation tier, `LaunchMode`, `Posture`), preserving `Field` (`Silver`/`Black`), `Swiss` (`Light`/`Dark`), and `hardware.rs` Canvas primitives unchanged.
- [x] 2.2 Migrate boolean toggles, inputs, and triggers in owning views (`lib.rs`, `rail.rs`, `canvas.rs`, `inspector.rs`, `settings/`) to `use_switch_parts` (`ThemeMode`, `sound_enabled`, `rack_bay_pinned`, `drawer_pinned`, MCP network toggle), `use_input_parts` (Composer `draft`, `+ New Workstream` name, `mcp.json` quick-add, Yield `answer_draft`), `use_button_parts` (Yield `Approve`/`Deny`/`Jump ↗`, `Stop (Esc)`, `Continue`, `Rollback`, `Mount in Finder`, `Editor / Finder ↗`), and `use_status_parts` (OLED status readout, active Yield summary).
- [x] 2.3 Migrate overlays, disclosures, and comboboxes (`lib.rs`, `palette.rs`, `rail.rs`, `inspector.rs`, `canvas.rs`, `settings/mod.rs`) to `use_dialog_parts`, `use_disclosure_parts`, `use_combobox_parts`, and `use_revealed_scope_unit` so `Settings`, `Command Palette`, `Host Mount Picker`, `Project Bay`, and `Right Inspector` publish `offPage` metadata when closed and auto-reveal synchronously on `nsh_act`.
- [x] 2.4 Replace duplicated `escape` handlers in `lib.rs` and `canvas.rs` with `AgentLayerStack` (`use_layer_stack()`) for deterministic LIFO overlay dismissal (`confirm_quit` → `mount_picker` → `open_prompt` → `palette` → `settings` → `yield_inspect` → unpinned `rack_bay` → `StageTab::Conversation`), and adopt `RovingFocus` for Project Rack (`Top` horizontal / `Side` vertical) and Project Bay cartridge keyboard navigation.

## Phase 3: E2E, Visual & `nsh-agent-mcp` Verification

- [x] 3.1 Add `AgentCoreHarness` headless test suites in `apps/alan-gui/` exercising `assert_parts_parity`, `assert_off_page_auto_reveal` (closing/opening `Settings`, `Palette`, `Mount Picker`, `Project Bay`, `Inspector`), `assert_confirm_token_guardrail`, `assert_ipc_socket_contract`, `RovingFocus` navigation, and `AgentLayerStack` LIFO `Esc` cascade.
- [x] 3.2 Run live `nsh-agent-mcp` stdio end-to-end verification against an isolated `Alan.app` (`ALAN_GUI_CONTROL_SOCKET` + `ALAN_GUI_VIEWPORT_SOCKET`), testing `nsh_ping`, `nsh_snapshot`, `nsh_query`, `nsh_act` two-phase `confirmToken` flows, `alan.session.focus` → `alan mcp-serve --attach` / `alan rpc --attach` handoff (`ADR-0066`), and Channel B denial of Yield/Posture/Mount/Submit attempts.
- [x] 3.3 Run full repository quality gates (`cargo fmt --check`, `cargo check --offline --locked`, `cargo test --offline --locked`, `cargo clippy --offline --all-targets -- -D warnings`, `CARGO_NET_OFFLINE=true nsh check`, `openspec validate --changes --strict`, `./scripts/check-openspec-current-surfaces.sh`, `./scripts/check-rust-source-size.sh`, `./scripts/check-rust-architecture.sh`, `./scripts/check-host-source-boundaries.sh`) and capture native macOS visual screenshots across `Field Silver`, `Field Black`, `Swiss Light`, and `Swiss Dark` (`Top` + `Side` rack, closed + open bay) confirming zero visual regression.
- [x] 3.4 Complete PR review, CI checks, and merge; then sync `openspec/changes/integrate-alan-gui-nsh-ui-sdk/specs/alan-gui-nsh-ui-sdk/spec.md` into `openspec/specs/` and archive under `openspec/changes/archive/YYYY-MM-DD-integrate-alan-gui-nsh-ui-sdk/`.


## ADR-0068 reconciliation

See [verification](verification.md) for the exercised paths, fixtures and limits.

- [x] 8.1 Implement the remaining semantic controls and viewport isolation delta against the continuous desktop.
- [x] 8.2 Test off-page and visible targets, stale confirmations, focus changes and denials through both sockets.
- [x] 8.3 Verify CI and review on the final commit. After implementation merges, sync only verified requirements and archive.
