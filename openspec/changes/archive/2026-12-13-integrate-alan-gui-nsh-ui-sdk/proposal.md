# Proposal

> **ADR-0068 scope** · This change owns semantic controls and viewport isolation.
> The original workbench milestones below record earlier designs. The current delta
> supersedes conflicting layout, version and execution assumptions. Checked tasks
> alone do not establish delivery. See [verification](verification.md) for the merged work and its limits.

## Current desktop contract

The standalone GUI uses the `nsh-ui-sdk` facade. Its lockfile resolves SDK
0.11.0, agent and behavior crates 0.10.0, and NSH core 0.9.0. The dependency
and layout descriptions in the original migration below are historical.
Use the [current requirements](specs/alan-gui-nsh-ui-sdk/spec.md) for focus,
confirmation and viewport capabilities. The continuous desktop removed rack
orientation and pinning. Namespace reveal selects a matching loaded page.
See [verification](verification.md) for exercised paths and remaining limits.

## Why

`Alan.app` (`apps/alan-gui/`) currently renders a custom pure-Rust NSH workbench (`Field` Silver/Black and `Swiss` Light/Dark, dual-orientation Project Rack + Split-Drawer Recessed Bay, Root-First lazy boot, and `aP` client projection), yet its UI controls are opaque to external orchestrators (`nsh-agent-mcp`, `alan mcp-serve`, `alan rpc`) and internal Alan agents have no safe, scoped way to inspect or adjust presentation state without risking kernel privilege boundaries. Integrating `nsh-ui-sdk v0.9.0` (`nsh-ui-agent`, `nsh-ui-behaviors`, `nsh-ui-nsh`) gives `Alan.app` a machine-inspectable `nsh-agent/0.3` semantic tree, composable Headless Parts and keyboard/overlay behaviors (`AgentLayerStack`, `RovingFocus`, `RevealedScope`), and a strict dual-tier IPC capability surface while keeping Alan's `aP` External Control Plane (`ADR-0066`) as the sole kernel execution authority.

## What Changes

- **Single `aP` Kernel Authority & Focus Discovery (`alan.session.focus`)**: Preserve Alan's `aP` External Control Plane (`namespace.ap.sock`, `alan ns`, `alan rpc`, `alan mcp-serve`) as the sole kernel execution authority, and expose a read-only `alan.session.focus` control via `StatusParts` publishing `project_key`, `runtime_dir`, `agent_path`, `boot_id`, and `link_state` so external orchestrators can discover and attach to the exact active session in `Alan.app`.
- **Single `nsh-ui-sdk v0.9.0` `AgentRegistry` + Dual-Tier Capability Surface**:
  - **Channel A (`control.sock` + `app.json`, `0o600`, same-user, owner/live-PID verified, exit cleanup, `ALAN_GUI_CONTROL_IPC=0` opt-out)**: Exposes the full `nsh-agent/0.3` semantic tree (`alan.rack.*`, `alan.stage.*`, `alan.inspector.*`, `alan.settings.*`, `alan.composer.*`, `alan.yield.*`, `alan.session.focus`). Kernel-mutating or privilege-changing controls (`alan.yield.approve`, `alan.yield.deny`, `alan.stage.rollback`, `alan.composer.submit`, `alan.mount.*`, `alan.settings.posture`, `alan.settings.mcp`) route strictly through `Alan.app`'s existing `aP` and Host Command Plane handlers and enforce `fail_closed_confirm_policy()` two-phase HMAC `confirmToken` verification; secret inputs redact values with `nsh_ui_agent::REDACTED` (`[redacted]`).
  - **Channel B (`viewport.sock` + single choke-point `dispatch_viewport_ipc_request` + `aP`-native viewport hint roadmap)**: Exposes a strictly scoped presentation plane for Alan's internal agents—never mounting `control.sock` into agent sandboxes. Physically exposes only read-only `alan.session.focus` and side-effect-free `alan.viewport.*` presentation controls (`stage_tab`, `bay_open`, `namespace_location`, `inspector_open`, `inspector_tab`, `diff_file`, `tape_frame`, `composer_draft` [prefill only, never submit], `notice`). `dispatch_viewport_ipc_request` filters `snapshot`, `query`, and `observe` streams to the allowlist and returns `AllowDecision::Deny` for every non-viewport control. Documents the `aP`-native viewport hint path so sandboxed agents can emit file-native hints consumed through `dispatch_viewport_ipc_request` with zero cross-sandbox socket exposure.
- **Zero Visual Regression & Incremental Headless Parts / Behaviors Adoption**: Preserve `Field` (`Silver`/`Black`), `Swiss` (`Light`/`Dark`), and `hardware.rs` Canvas primitives 100% unchanged while incrementally adopting `use_agent_root()`, all 10 `use_*_parts` hooks (`use_tabs_parts`, `use_select_parts`, `use_switch_parts`, `use_dialog_parts`, `use_input_parts`, `use_button_parts`, `use_disclosure_parts`, `use_combobox_parts`, `use_status_parts`, and `use_list_parts` where list semantics apply), `use_revealed_scope_unit` (`offPage` discovery for Settings, Command Palette, Mount Picker, Project Bay, and Right Inspector), `AgentLayerStack` (unified LIFO `Esc` cascade), and `RovingFocus` (Project Rack and Bay keyboard navigation).

## Capabilities

### New Capabilities

- `alan-gui-nsh-ui-sdk`: Semantic UI automation, dual-tier capability surface (`control.sock` + `app.json` and allowlisted `viewport.sock`), `alan.session.focus` discovery for `ADR-0066` attachment, and Headless Parts / Behaviors integration in `apps/alan-gui/`.

### Modified Capabilities

None in `openspec/specs/` (layers semantic instrumentation, dual-tier IPC, and Headless Parts/Behaviors onto `apps/alan-gui/` while preserving the pure-`aP` boundary of `add-file-tree-native-alan-gui`, the UX/material contracts of `refine-alan-gui-workbench-ux`, and the `aP` kernel authority of `add-file-native-external-control-plane` / `ADR-0066`).

## Impact

- **`apps/alan-gui/Cargo.toml` & `Cargo.lock`**: Adds `nsh-ui-agent`, `nsh-ui-behaviors`, and `nsh-ui-nsh` (`nsh-ui-sdk v0.9.0`) strictly inside the independent `apps/alan-gui/` Cargo workspace without altering root `Cargo.toml` or `crates/`.
- **`apps/alan-gui/src/`**: Adds `agent_bridge.rs` and `control_ipc.rs`, wires `use_agent_root()`, `alan.session.focus`, dual-tier IPC servers, and incremental Headless Parts / `use_revealed_scope_unit` / `AgentLayerStack` / `RovingFocus` bindings across `lib.rs`, `state.rs`, `rail.rs`, `canvas.rs`, `inspector.rs`, `palette.rs`, `tape_view.rs`, `changes_view.rs`, and `settings/`.
- **External Orchestrator & Internal Agent Workflows**: Enables `nsh-agent-mcp` to inspect and verify `Alan.app` UI state, hand off kernel operations to `alan mcp-serve` / `alan rpc --attach` via `alan.session.focus`, and constrain internal agents to side-effect-free viewport presentation changes.
