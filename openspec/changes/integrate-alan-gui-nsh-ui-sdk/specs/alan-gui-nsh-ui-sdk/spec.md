# Spec Delta

## Purpose

Defines the `nsh-ui-sdk v0.9.0` semantic automation, dual-tier IPC capability surface (`control.sock` + `app.json` and allowlisted `viewport.sock`), `ADR-0066` `alan.session.focus` discovery, and Headless Parts / Behaviors integration contract for `Alan.app` (`apps/alan-gui/`).

## ADDED Requirements

### Requirement: Alan aP remains sole kernel authority and exposes alan.session.focus discovery
`Alan.app` SHALL keep Alan's `aP` External Control Plane (`namespace.ap.sock`, `alan ns`, `alan rpc`, `alan mcp-serve`) as the sole kernel execution authority and SHALL expose a read-only `alan.session.focus` control via `StatusParts` for external orchestrator discovery and attachment.

#### Scenario: External orchestrator inspects alan.session.focus to attach over aP
- **WHEN** `Alan.app` has an active or selected project session and an external orchestrator queries `alan.session.focus` via `nsh-agent/0.3`
- **THEN** `alan.session.focus` returns read-only state containing `project_key`, `runtime_dir`, `agent_path`, `boot_id`, and `link_state`
- **AND** the external orchestrator can attach directly to `namespace.ap.sock` via `alan mcp-serve --attach`, `alan rpc --attach`, or `alan attach` without `Alan.app` duplicating runtime execution

#### Scenario: Kernel-mutating UI controls route strictly through aP and Host Command Plane
- **WHEN** an external caller invokes `alan.yield.approve`, `alan.yield.deny`, `alan.stage.rollback`, `alan.composer.submit`, `alan.mount.*`, `alan.settings.posture`, or `alan.settings.mcp` over Channel A
- **THEN** `Alan.app` routes the operation strictly through its existing `aP` `AgentActorView::Client` and Host Command Plane handlers (`worker::Intent`, `host_runner`, `cli_bridge`) without introducing a side-channel kernel RPC

### Requirement: Single AgentRegistry serves Channel A control.sock with app.json discovery and fail-closed guardrails
`Alan.app` SHALL initialize a single root `nsh-ui-sdk v0.9.0` `AgentRegistry` (`use_agent_root()`) and expose Channel A (`control.sock` + `app.json`) with `0o600` permissions, same-UID verification, owner and live-PID verification, exit cleanup, `ALAN_GUI_CONTROL_IPC=0` opt-out, two-phase `confirmToken` enforcement, and secret redaction.

#### Scenario: Channel A binds control.sock and writes owner-verified app.json unless opted out
- **WHEN** `Alan.app` starts with `ALAN_GUI_CONTROL_IPC` unset or enabled versus `ALAN_GUI_CONTROL_IPC=0`
- **THEN** by default `Alan.app` creates a `0o700` per-user directory, binds `control.sock` with `0o600` permissions without clobbering any live listener, enforces same-UID peer verification, writes `app.json` (`0o600`) carrying `pid`, `uid`, `boot_id`, and socket paths, and unlinks its socket and `app.json` on clean exit
- **AND** when `ALAN_GUI_CONTROL_IPC=0` is set, `Alan.app` skips binding both Channel A and Channel B IPC listeners

#### Scenario: Guarded Channel A controls enforce fail_closed_confirm_policy two-phase confirmToken
- **WHEN** an external caller invokes `act` on `alan.yield.approve`, `alan.yield.deny`, `alan.stage.rollback`, `alan.composer.submit`, `alan.mount.*`, `alan.settings.posture`, or `alan.settings.mcp` without a valid `confirmToken`
- **THEN** `dispatch_ipc_request` with `fail_closed_confirm_policy()` returns `confirmation-required` with a stateless HMAC `confirmToken` bound to the exact action payload without executing the mutation
- **AND** re-invoking `act` with that valid `confirmToken` executes the handler and returns `ok`

#### Scenario: Secret inputs redact values across snapshot, query, and observe
- **WHEN** a secret input (such as an API key or credential field) holds a non-empty value and is inspected via `snapshot`, `query`, or `observe`
- **THEN** the `AgentRegistry` replaces the exposed value with `nsh_ui_agent::REDACTED` (`[redacted]`) while preserving length/presence metadata as permitted by `nsh-ui-agent`

### Requirement: Channel B viewport.sock isolates internal agents through dispatch_viewport_ipc_request
`Alan.app` SHALL expose Channel B (`viewport.sock`) through a single choke-point `dispatch_viewport_ipc_request` that restricts visibility and actions strictly to read-only `alan.session.focus` and side-effect-free `alan.viewport.*` presentation controls, never mounting `control.sock` into agent sandboxes.

#### Scenario: Channel B snapshot, query, and observe hide non-viewport controls
- **WHEN** a caller issues `snapshot`, `query`, or `observe` over `viewport.sock`
- **THEN** `dispatch_viewport_ipc_request` returns only `alan.session.focus` and allowlisted `alan.viewport.*` controls (`stage_tab`, `bay_open`, `namespace_location`, `inspector_open`, `inspector_tab`, `diff_file`, `tape_frame`, `composer_draft`, `notice`), stripping all `alan.yield.*`, `alan.mount.*`, `alan.settings.*`, and `alan.composer.submit` entries

#### Scenario: Channel B act allows only presentation controls and denies privileged mutations
- **WHEN** a caller issues `act` over `viewport.sock` targeting `alan.viewport.stage_tab` or `alan.viewport.composer_draft` versus targeting `alan.yield.approve`, `alan.settings.posture`, `alan.mount.*`, `alan.stage.rollback`, or `alan.composer.submit`
- **THEN** allowlisted `alan.viewport.*` presentation updates succeed (`composer_draft` prefills draft text without submitting)
- **AND** any non-viewport control resolves to `AllowDecision::Deny` inside `dispatch_viewport_ipc_request` without triggering confirmation minting or mutation

#### Scenario: Sandboxed agents route file-native aP viewport hints through the same choke point
- **WHEN** a sandboxed Alan agent emits a file-native `aP` viewport hint without access to `control.sock` or `viewport.sock`
- **THEN** `Alan.app` dispatches the hint exclusively through `dispatch_viewport_ipc_request`, preserving the exact same allowlist and `AllowDecision::Deny` invariant

#### Scenario: The focused Machine publishes a typed aP rollback notice
- **WHEN** the current live Agent tile observes a newly appended rollback notice of a supported version in `machine/ui/events`
- **THEN** dispatch a fixed non-blocking reminder exclusively through `dispatch_viewport_ipc_request` under the same allowlist and `AllowDecision::Deny` invariant without granting either socket
- **AND** never forward raw runtime text, replay an existing notice on attach or focus change, or attribute successful file restoration to the hint

### Requirement: Incremental Headless Parts and Behaviors migration preserves keyboard and overlay behavior
`Alan.app` SHALL adopt `nsh-ui-sdk v0.9.0` Headless Parts (`use_*_parts`), `use_revealed_scope_unit`, `AgentLayerStack`, and `RovingFocus` in owning view modules without regressing keyboard, overlay or agent-discovery behavior. Visual presentation (design system, navigator layout, appearance modes) is owned by `polish-alan-gui-pro-workbench`, which supersedes the earlier `Field` / `Swiss` and `hardware.rs` parity clause.

#### Scenario: Closed overlays remain offPage-discoverable and auto-reveal on act
- **WHEN** `Settings`, `Command Palette`, `Host Mount Picker`, the collapsed project agent list, or `Right Inspector` is closed and an `nsh-agent/0.3` caller snapshots with `includeOffPage: true` or acts on a nested child control
- **THEN** `use_revealed_scope_unit` keeps `offPage` metadata registered and synchronously mounts the target subtree during `AgentRegistry::act` settle steps without breaking normal UI `effect` reactivity

#### Scenario: Unified AgentLayerStack Escape cascade and RovingFocus preserve keyboard behavior
- **WHEN** the user opens layered overlays and navigates sidebar project and agent rows with arrow keys
- **THEN** `AgentLayerStack` dismisses the top-most dismissible layer in deterministic LIFO order on `Esc`, and `RovingFocus` navigates sidebar rows without mouse-cadence regressions

### Requirement: Semantic focus distinguishes a view from its target
The registry SHALL distinguish tile identity, view kind and current scoped resource from the selected Process. Viewport hints SHALL remain presentation-only.

#### Scenario: Navigate without delegated authority
- **WHEN** an internal caller requests an allowed reveal of a visible diff, Tape frame or Namespace location
- **THEN** resolve the intended view without exposing a new resource or altering a pending approval
- **AND** reject attempts to submit, restore work, answer a decision or widen a grant through the viewport

#### Scenario: Reveal an existing Namespace page
- **WHEN** a caller presses `alan.viewport.namespace_location` with the tile ID, boot ID and path from a previously observed Namespace view
- **THEN** select only an open, unhidden tile on the focused live boot whose loaded page still matches that exact path
- **AND** reject missing, loading, failed, hidden or stale pages without opening a location, issuing a read, switching Process or dismissing a pending decision

#### Scenario: Confirmation outlives its target
- **WHEN** trusted UI automation presents a confirmation after the boot, target, action arguments or request identity changed
- **THEN** reject the stale action without falling back to current focus

#### Scenario: An operation receipt and a viewport hint coexist
- **WHEN** a caller reads, posts or clears a viewport notice while an operation receipt is present
- **THEN** expose only the separate hint value and retain the operation receipt with display priority
- **AND** label hints by source, reject outcome fields and never treat a hint as delivery evidence
