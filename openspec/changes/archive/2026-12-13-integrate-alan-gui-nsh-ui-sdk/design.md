# Design: Integrate `nsh-ui-sdk` into `Alan.app` (`apps/alan-gui/`)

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

## Context

`apps/alan-gui/` is an independent pure-Rust `nsh` (`=0.8.0`) macOS desktop workbench (`Alan.app`, bundle ID `systems.thinksmart.alan`) that projects Alan runtime state strictly over `aP` (`AgentActorView::Client` via `alan-ap`, `alan-shell`, and `alan-agent-protocol`) and launches per-project `alan host serve` hosts via the bundled `alan` binary. Its visual design (`Field` Silver/Black and `Swiss` Light/Dark, Canvas primitives in `hardware.rs`, dual-orientation `Top | Side` 1U Project Rack + Split-Drawer Recessed Bay, Global `Needs You` Yield bar, Stage `Chat | Tape | Changes`, and 2-tab Right Inspector) is defined by `refine-alan-gui-workbench-ux`. Its kernel external control surface is defined by [ADR-0066 / add-file-native-external-control-plane](../../../../docs/adr/0066-file-native-external-control-plane.md).

`nsh-ui-sdk v0.9.0` (`nsh-ui-agent`, `nsh-ui-behaviors`, `nsh-ui-nsh`, `nsh-agent-mcp`) provides:
- `nsh-agent/0.3` semantic registry (`AgentRegistry`), NDJSON Unix socket server (`IpcServer` / `dispatch_ipc_request`), fail-closed two-phase HMAC `confirmToken` enforcement (`fail_closed_confirm_policy`), and `REDACTED` (`[redacted]`) secret masking.
- 10 Composable Headless Parts (`use_tabs_parts`, `use_select_parts`, `use_switch_parts`, `use_dialog_parts`, `use_list_parts`, `use_input_parts`, `use_button_parts`, `use_disclosure_parts`, `use_combobox_parts`, `use_status_parts`) uniting `AgentRegistry`, ambient `PartsStore` (`use_part` / `use_part_in`), accessibility props, and `ChangeSource::Pointer` vs `ChangeSource::Agent` synchronization.
- Reactive behavior primitives (`AgentLayerStack`, `RovingFocus`, `FocusScopeHandle`, `use_revealed_scope_unit` for `offPage` subtrees) and headless verification helpers (`AgentCoreHarness`, `assert_parts_parity`, `assert_off_page_auto_reveal`, `assert_confirm_token_guardrail`, `assert_ipc_socket_contract`).

```text
  External Orchestrator (nsh-agent-mcp / GUI QA)        Internal Alan Agent (Sandboxed)
                       │                                               │
            Channel A: control.sock + app.json              Channel B: viewport.sock
            (0o600, same-UID, PID/inode checked)            (0o600, or aP viewport hints)
                       │                                               │
                       ▼                                               ▼
         dispatch_ipc_request                           dispatch_viewport_ipc_request
         + fail_closed_confirm_policy()                 (allowlist filter + AllowDecision::Deny
                       │                                 for all non-viewport controls)
                       └───────────────┬───────────────────────────────┘
                                       ▼
                     Single AgentRegistry (use_agent_root)
                     + Alan.app Store / Headless Parts
                                       │
           ┌───────────────────────────┴───────────────────────────┐
           ▼                                                       ▼
   Pure UI / Viewport Signals                     Kernel / Privilege Mutations
   (Rack, Bay, Stage tabs,                        (Yield respond, Rollback, Submit,
    Theme, Style, Inspector)                       Host Mount, Posture, MCP install)
                                                                   │
                                                                   ▼
                                                   Existing aP / Host Command Plane
                                                   (worker::Intent, host_runner, cli_bridge)
                                                                   ▲
                                                                   │
  ADR-0066 Orchestrator (alan mcp-serve / alan rpc --attach) ──────┘
  discovers exact active runtime_dir + agent_path via `alan.session.focus`
```

## Goals / Non-Goals

### Goals
- Keep Alan's `aP` External Control Plane (`namespace.ap.sock`, `alan ns`, `alan rpc`, `alan mcp-serve`) as the **sole kernel execution authority**—never adding a side-channel kernel RPC or bypassing `AgentActorView::Client` / Host Command Plane.
- Expose a read-only `alan.session.focus` status control (`StatusParts`) so `nsh-agent-mcp` and `ADR-0066` orchestrators can inspect `{ project_key, runtime_dir, agent_path, boot_id, link_state }` and attach cleanly to the active session.
- Stand up a single `nsh-ui-sdk v0.9.0` `AgentRegistry` (`use_agent_root()`) driving a dual-tier IPC capability surface (`Channel A` `control.sock` + `app.json` for host-trusted automation; `Channel B` `viewport.sock` via `dispatch_viewport_ipc_request` for sandboxed/internal presentation-only agents).
- Migrate `Alan.app` views incrementally to Headless Parts (`use_*_parts`), `use_revealed_scope_unit`, `AgentLayerStack`, and `RovingFocus` with **zero visual regression** across `Field` (`Silver`/`Black`) and `Swiss` (`Light`/`Dark`) editions and `hardware.rs` Canvas primitives.
- Keep `apps/alan-gui/` isolated in its own Cargo workspace without adding any `alan-*` dependencies to `crates/` or violating `check-rust-architecture.sh` / `check-host-source-boundaries.sh`.

### Non-Goals
- Duplicating `alan mcp-serve` or `alan rpc` inside `Alan.app`; `control.sock` governs the GUI workbench surface and routes kernel operations through existing `Alan.app` `aP` / Host Command Plane handlers.
- Mounting `control.sock` inside agent sandboxes or permitting Channel B callers to approve Yields, escalate `Posture`, mutate Host Mounts, trigger `Rollback`, or submit prompts.
- Modifying `hardware.rs` Canvas rendering, `Field`/`Swiss` visual tokens, or `refine-alan-gui-workbench-ux` layout geometry.
- Adding a private persistent database, standing background daemon, or non-Unix IPC transport.

## Design Decisions

### 1. Single `aP` Kernel Authority & `alan.session.focus` Discovery (`ADR-0066` Interoperability)

External orchestrators often pair `nsh-agent-mcp` (UI inspection/control) with `alan mcp-serve` or `alan rpc --attach` (kernel execution). Rather than inventing a second runtime protocol in `Alan.app`:
- **`alan.session.focus` (`StatusParts`)**: Registered under `agent_bridge::ids::SESSION_FOCUS` (`"alan.session.focus"`), backed reactively by `Store::focused()` and `Store::focused_project()`. Its `state` map publishes:
  - `project_key`: `Option<String>` (selected project identifier)
  - `runtime_dir`: `Option<String>` (validated `Candidate.runtime_dir` path when attached)
  - `agent_path`: `Option<String>` (active `/agent/root` or `/agent/<pid>`)
  - `boot_id`: `Option<String>` (`Candidate.status.boot_id`)
  - `link_state`: `&'static str` (`"unlaunched"` | `"starting"` | `"attaching"` | `"live"` | `"lost"`)
- **Zero-duplication handoff**: An external orchestrator reads `alan.session.focus` over `control.sock` (via `nsh_snapshot` / `nsh_query`), extracts `runtime_dir` and `agent_path`, and attaches directly via `alan mcp-serve --attach`, `alan rpc --attach`, `alan attach --runtime-dir <dir> --agent <path>`, or `alan ns`.
- **Single-source kernel routing**: Every kernel-mutating or privilege-changing semantic control in `Alan.app` delegates strictly to existing `Store` / `worker::Intent` / `host_runner` / `cli_bridge` handlers:
  - `alan.yield.approve` / `alan.yield.deny` / `alan.yield.answer` → `Store::respond` → `worker::Intent::Respond` (`requests/<id>/response`)
  - `alan.stage.rollback` → `Store::rollback_to_turns` / `Store::rollback_to_frame` → `worker::Intent::Rollback` (`machine/ctl`)
  - `alan.composer.submit` / `alan.composer.steer` / `alan.composer.interrupt` / `alan.composer.continue_queue` → `Store::submit` / `Store::interrupt` / `Store::continue_queue` → `worker::Intent::{Submit, Interrupt, ContinueQueue}` (`io/input`, `machine/ctl`)
  - `alan.mount.*` → `Store::add_mount_chip` / `Store::toggle_mount_chip_rw` / `cli_bridge::save_host_grant_sync` (`alan host grant`) and `Store::toggle_finder_mount` (`alan ns reify`)
  - `alan.settings.posture` → `Store::default_posture` (applied when `host_runner` launches `alan host serve`; never escalates to `unsafe-host-account`)
  - `alan.settings.mcp` → `cli_bridge::{install_mcp_json_sync, enable_package_sync, disable_package_sync, uninstall_package_sync}` (`alan q`)

### 2. Single `AgentRegistry` + Dual-Tier Capability Surface (`agent_bridge.rs` & `control_ipc.rs`)

#### Workspace & Crate Wiring
`apps/alan-gui/Cargo.toml` adds `nsh-ui-agent`, `nsh-ui-behaviors`, and `nsh-ui-nsh` pinned to `nsh-ui-sdk` `tag = "v0.9.0"` (matching `m3-nsh`). Because `apps/alan-gui/` is an independent Cargo workspace, root `Cargo.toml` and `scripts/check-rust-architecture.sh` remain untouched.

#### Semantic Tree Taxonomy (`agent_bridge::ids`)
All controls register into the single root `AgentRegistry` created by `use_agent_root()` in `apps/alan-gui/src/lib.rs`:

| Domain | Canonical Semantic IDs (`nsh-agent/0.3`) | Guardrail / Sensitivity |
| --- | --- | --- |
| Session Focus | `alan.session.focus` (`StatusParts`) | Read-only (`project_key`, `runtime_dir`, `agent_path`, `boot_id`, `link_state`) |
| Project Rack & Bay | `alan.rack.layout`, `alan.rack.project`, `alan.rack.bay_open`, `alan.rack.bay_pinned`, `alan.rack.agent_focus`, `alan.rack.workstream_name`, `alan.rack.workstream_isolation`, `alan.rack.workstream_create`, `alan.rack.scratchpad`, `alan.rack.open_project` | Presentation + `workstream_create` (`cli_bridge::create_workstream_sync`) |
| Center Stage | `alan.stage.tab`, `alan.stage.diff_file`, `alan.stage.tape_filter`, `alan.stage.tape_frame`, `alan.stage.notice`, `alan.stage.handoff`, `alan.stage.rollback` | `alan.stage.rollback` requires `confirm` + `confirmToken` (`aP` `machine/ctl`) |
| Right Inspector | `alan.inspector.open`, `alan.inspector.tab`, `alan.inspector.pinned`, `alan.inspector.fs_path`, `alan.inspector.finder_mount` | `alan.inspector.finder_mount` triggers `alan ns reify` |
| Composer & Mounts | `alan.composer.draft`, `alan.composer.submit`, `alan.composer.steer`, `alan.composer.interrupt`, `alan.composer.continue_queue`, `alan.mount.picker_open`, `alan.mount.picker_query`, `alan.mount.chip_toggle`, `alan.mount.chip_remove` | `alan.composer.submit` (`confirm` + `confirmToken` when launching/mutating), `alan.mount.*` (`confirm` + `confirmToken` for RW/grant persistence; routed via Host Command Plane) |
| Yield Triage | `alan.yield.current`, `alan.yield.next`, `alan.yield.prev`, `alan.yield.inspect_open`, `alan.yield.jump`, `alan.yield.answer_draft`, `alan.yield.approve`, `alan.yield.deny`, `alan.yield.answer` | `alan.yield.approve`, `alan.yield.deny`, `alan.yield.answer` MUST declare `confirm` + enforce `confirmToken` (`aP` `requests/<id>/response`) |
| Settings & Overlays | `alan.settings.open`, `alan.settings.tab`, `alan.settings.theme`, `alan.settings.style`, `alan.settings.sound`, `alan.settings.launch_mode`, `alan.settings.posture`, `alan.settings.mcp`, `alan.settings.skills`, `alan.settings.memory`, `alan.settings.routing`, `alan.palette.open`, `alan.palette.query` | `alan.settings.posture` and `alan.settings.mcp` (`confirm` + `confirmToken`); any secret credential fields set `secret: true` and mask values with `nsh_ui_agent::REDACTED` (`[redacted]`) |
| Viewport Aliases | `alan.viewport.{stage_tab,bay_open,namespace_location,inspector_open,inspector_tab,diff_file,tape_frame,composer_draft,notice}` | Side-effect-free presentation controls shared with Channel B (`composer_draft` prefill only, never submits) |

#### Channel A: `control.sock` + `app.json` (Host-Trusted Control Plane)
- **Paths & Opt-Out**:
  - Default runtime directory: per-user `0o700` directory under `$HOME/Library/Application Support/alan/` on macOS (or `$XDG_STATE_HOME/alan/` / `$XDG_RUNTIME_DIR/alan/` on non-macOS), containing `control.sock` (`0o600`) and `app.json` (`0o600`). Overridable via `ALAN_GUI_CONTROL_SOCKET` (and companion `app.json` in the same directory) for isolated test harnesses.
  - Opt-out: `ALAN_GUI_CONTROL_IPC=0` skips binding both Channel A and Channel B listeners cleanly.
- **Security & Lifecycle Contract**:
  - `bind_control_listener` checks `symlink_metadata`, refuses non-socket paths, probes live listeners via `UnixStream::connect` so a live `Alan.app` instance is never clobbered, unlinks only stale `ConnectionRefused` sockets, creates parent dir (`0o700`), binds socket, and enforces `0o600` permissions.
  - Peer credential verification on every accepted connection verifies `geteuid()` parity (`getpeereid` on macOS / `SO_PEERCRED` on Linux).
  - `app.json` writes `{ "app_id": "systems.thinksmart.alan", "protocol": "nsh-agent/0.3", "pid": <pid>, "uid": <euid>, "socket": "<path>", "viewport_socket": "<path>", "started_at": <epoch_ms> }` atomically (`0o600`) only after the listener binds. Stale `app.json` discovery checks owner UID and `kill(pid, 0)` liveness.
  - Normal exit cleanup registers both `control.sock` (via `nsh_ui_agent::ipc::register_process_exit_socket_cleanup` with `(dev, ino)` verification) and `app.json` cleanup (`pid`-verified unlink on graceful drop/exit).
- **Dispatch & `confirmToken` Policy**:
  - Thread-safe `ControlEnvelope` channel marshals NDJSON `IpcRequest` lines (bounded to 1 MiB per line) onto the `nsh-core` engine thread (`spawn_detached` / `AgentIpcQueue`).
  - `observe` / `unobserve` stream live `IpcEvent::change` NDJSON notifications directly via `AgentRegistry::observe`.
  - `act` executes strictly through `dispatch_ipc_request(registry, req, Some(&fail_closed_confirm_policy()))`:
    - Any control carrying a `confirm` prompt (`alan.yield.approve`, `alan.yield.deny`, `alan.yield.answer`, `alan.stage.rollback`, `alan.composer.submit`, `alan.mount.*`, `alan.settings.posture`, `alan.settings.mcp`) returns `AllowDecision::RequireConfirmation` on phase 1, minting a stateless HMAC-SHA256 `confirmToken` bound to the exact `(ref, action, args)` payload and TTL, and succeeds only on phase 2 when the caller echoes the valid `confirmToken`.

#### Channel B: `viewport.sock` + Single Choke-Point `dispatch_viewport_ipc_request`
- **Physical Isolation**:
  - `viewport.sock` binds in the same per-user `0o700` directory (or `ALAN_GUI_VIEWPORT_SOCKET`) with `0o600` permissions, same-UID verification, live-PID/inode exit cleanup, and bounded 1 MiB NDJSON framing—completely separate from `control.sock`.
  - `control.sock` is **never** mounted into or exposed inside Alan agent sandboxes.
- **Single Choke-Point (`dispatch_viewport_ipc_request`)**:
  - Every request arriving on Channel B passes through one non-bypassable function `dispatch_viewport_ipc_request(registry: &AgentRegistry, req: &IpcRequest) -> IpcResponse`:
    1. **`ping`**: Returns standard `PingResult::current_rust()` metadata tagged with `"channel": "viewport"`.
    2. **`snapshot` / `query`**: Calls `registry.snapshot_page` / `registry.query` and strictly filters the returned `components` to the Channel B allowlist:
       - Read-only `alan.session.focus`
       - `alan.viewport.stage_tab`
       - `alan.viewport.bay_open`
       - `alan.viewport.namespace_location` (press with one existing view from `alan.session.focus`, including `tile_id`, `boot_id` and `path`)
       - `alan.viewport.inspector_open`
       - `alan.viewport.inspector_tab`
       - `alan.viewport.diff_file`
       - `alan.viewport.tape_frame`
       - `alan.viewport.composer_draft` (prefill only; never exposes submission trigger)
       - `alan.viewport.notice`
       Recomputes `total` / `returned` counts after filtering so non-allowlisted control IDs, labels, and state never cross the Channel B boundary.
    3. **`observe`**: Wraps `ObserveOptions` / event emission with the identical allowlist filter (`alan.session.focus` + `alan.viewport.*`), dropping any change event for non-allowlisted controls.
    4. **`act`**: Invokes `dispatch_ipc_request(registry, req, Some(&viewport_allow_policy()))` where `viewport_allow_policy` resolves each step's target control ID and returns:
       - `AllowDecision::Allow` **only** if the target control is one of the nine mutable `alan.viewport.*` presentation IDs above (`composer_draft` sets draft text only and never submits);
       - `AllowDecision::Deny` for **every other control**—including `alan.session.focus` (read-only), `alan.yield.*`, `alan.settings.posture`, `alan.settings.mcp`, `alan.mount.*`, `alan.stage.rollback`, and `alan.composer.submit`.
       Because `AllowDecision::Deny` executes before any action handler runs, self-approval of Yields, Posture escalation, Host Mount mutation, and self-submission are physically impossible on Channel B.
- **File-native presentation hints**. The first producer is the Machine's
  versioned rollback notice on `<agent>/machine/ui/events`. The current
  `notice` file can already contain a subsequent warning by refresh time.
  The worker keeps a cursor for its current boot, focus epoch and concrete
  Agent. Attach, reconnect and focus changes establish a baseline. Each
  refresh reads at most 64 KiB of new records. If the stream is unavailable,
  shrinks or grows beyond that bound, skip the gap. A batch with a supported
  rollback notice for the visible Agent tile requests one fixed reminder
  about file and external effects. This best-effort hint cannot replace a
  control result or persistent warning.
  The adapter forwards neither runtime prose nor caller-selected actions.
  It routes the reminder through `dispatch_viewport_ipc_request` and the
  same viewport allowlist as Channel B, without handing either listener to
  the producer. General Agent-authored viewport requests remain future work.

### 3. Zero Visual Regression & Incremental Headless Parts / Behaviors Migration

Every existing visual token, `ThemeMode` (`Light`/`Dark`), `StyleEdition` (`Field`/`Swiss`), `hardware.rs` Canvas primitive, and layout dimension (`42px` topbar, `36px` Yield bar, `Top` 1U Eurorack + multi-row bay, `Side` 1U Rack + vertical bay, `300px` Right Inspector) remains **100% visually unchanged**.

Migration binds Headless Parts inside the owning view modules and shares them via `use_part` / `use_part_in`:
- **Root (`lib.rs` + `agent_bridge.rs`)**:
  - `use_agent_root()` initializes the root `AgentRegistry` and `AgentLayerStack` on `App` startup before rendering `workbench_root`.
  - `AgentLayerStack` unifies the LIFO `escape` cascade currently duplicated between `lib.rs` (`shortcuts`) and `canvas.rs` (`composer` `escape` handler): `confirm_quit` → `mount_picker` → `open_prompt` → `palette` → `settings` → `yield_inspect` → unpinned `rack_bay` → `StageTab::Conversation`.
- **`use_tabs_parts`**:
  - Center Stage switcher (`Chat` | `Tape` | `Changes`) → `alan.stage.tab`
  - Right Inspector switcher (`Mounts & Inbox` | `Files`) → `alan.inspector.tab`
  - Settings left rail (`Mcp` | `Routing` | `Skills` | `Memory` | `General`) → `alan.settings.tab`
  - `Tape` view filter (`All` | `Tools` | `Checkpoints`) → `alan.stage.tape_filter`
- **`use_select_parts`**:
  - Rack layout (`Top` | `Side`) → `alan.rack.layout`
  - Design edition (`Field` | `Swiss`) → `alan.settings.style`
  - Workstream isolation selector (`Read-Only` | `Shared` | `Isolated (CoW)`) → `alan.rack.workstream_isolation`
  - Settings launch defaults (`LaunchMode`, `Posture`) → `alan.settings.launch_mode`, `alan.settings.posture` (guarded with `confirm` + `confirmToken`)
- **`use_switch_parts`**:
  - Theme (`Light` | `Dark`) → `alan.settings.theme`
  - Sound (`On` | `Muted`) → `alan.settings.sound`
  - Project Bay `Pin` → `alan.rack.bay_pinned`
  - Right Inspector `Pin` → `alan.inspector.pinned`
  - MCP `Stdio network` (`Confined` | `Allow network`) & package toggles → `alan.settings.mcp`
- **`use_dialog_parts` + `use_revealed_scope_unit`**:
  - `Settings & Extensions` (`alan.settings.open`), `Command Palette` (`alan.palette.open`), `Host Mount Picker` (`alan.mount.picker_open`), `Open Project` sheet, and `Confirm Quit` modal register as `offPage` scopes wrapped in `use_revealed_scope_unit` so they remain discoverable in `snapshot(includeOffPage: true)` / `query` when closed and auto-reveal synchronously during `nsh_act` batches.
- **`use_disclosure_parts` + `use_revealed_scope_unit`**:
  - `Project Bay` (`alan.rack.bay_open`), `Right Inspector` (`alan.inspector.open`), `Needs You` inline `Inspect` panel (`alan.yield.inspect_open`), `+ New Workstream` inline form, and `Action Summary` / `Handoff Receipt` command disclosures.
- **`use_input_parts`**:
  - Composer draft (`alan.composer.draft`), inline `+ New Workstream` name (`alan.rack.workstream_name`), Settings `Quick Add mcp.json` (`alan.settings.mcp`), Yield free-text answer (`alan.yield.answer_draft`), and any secret inputs marked `secret: true` (`REDACTED`).
- **`use_combobox_parts`**:
  - `⌘K` Command Palette (`alan.palette.query` + item selection/execution) and `⌘⇧M` Host Mount fuzzy picker (`alan.mount.picker_query` + folder grant selection).
- **`use_button_parts`**:
  - Yield triage (`Approve`, `Deny`, `Prev`, `Next`, `Jump ↗`), Composer transport (`Submit`, `Steer`, `Stop (Esc)`, `Continue`), `Tape` rollback, `Open in Editor`, `Mount in Finder`.
- **`use_status_parts`**:
  - `alan.session.focus`, topbar OLED readout, and active Yield summary.
- **`RovingFocus`**:
  - Applied to Project Rack blades (`RovingOrientation::Horizontal` in `Top`, `RovingOrientation::Vertical` in `Side`) and Project Bay cartridges (`RovingOrientation::Both` in `Top` grid, `RovingOrientation::Vertical` in `Side` stack) for arrow/`Home`/`End` keyboard navigation without disturbing mouse click cadence.

## Risks / Trade-offs

- **Stale socket or `app.json` after abnormal process termination (`SIGKILL`)** → `bind_control_listener` probes `UnixStream::connect` before removing a socket file, and `app.json` readers verify both `uid == geteuid()` and `kill(pid, 0)` liveness before attaching; normal exits unlink both via inode/PID-checked `atexit` cleanup.
- **Channel B bypass via ref/synonym resolution or `observe` leak** → Centralize ALL Channel B `ping`, `snapshot`, `query`, `observe`, and `act` handling inside `dispatch_viewport_ipc_request` so filtering and `AllowDecision::Deny` happen after ref resolution on canonical component IDs, with dedicated negative unit tests proving Yield/Posture/Mount/Submit denial.
- **Headless Parts regression on custom `hardware.rs` Canvas widgets** → Keep `hardware.rs` Canvas drawing functions pure and attach `.bind_*()` attributes or `use_part` handles only to the enclosing interactive container views (`rail.rs`, `canvas.rs`, `inspector.rs`, `palette.rs`, `settings/`), verified by visual screenshot QA across all 4 edition-theme pairs and both Rack orientations.
- **Source-size discipline in `apps/alan-gui/src/`** → Keep `agent_bridge.rs` (coordinator + `ids` + `session.focus`) and `control_ipc.rs` (Channel A + Channel B servers + `dispatch_viewport_ipc_request` + `app.json`) concise and modular, and co-locate view-specific `use_*_parts` calls in their owning modules (`rail.rs`, `canvas.rs`, `inspector.rs`, `palette.rs`, `settings/`).
