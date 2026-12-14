## MODIFIED Requirements

### Requirement: Channel B viewport.sock isolates internal agents through dispatch_viewport_ipc_request
`Alan.app` SHALL expose Channel B (`viewport.sock`) through a single choke-point `dispatch_viewport_ipc_request` that restricts visibility and actions strictly to read-only `alan.session.focus` and side-effect-free `alan.viewport.*` presentation controls, never mounting `control.sock` into agent sandboxes.

#### Scenario: Channel B snapshot, query, and observe hide non-viewport controls
- **WHEN** a caller issues `snapshot`, `query`, or `observe` over `viewport.sock`
- **THEN** `dispatch_viewport_ipc_request` returns only `alan.session.focus` and allowlisted `alan.viewport.*` controls (`stage_tab`, `namespace_location`, `inspector_open`, `inspector_tab`, `diff_file`, `tape_frame`, `composer_draft`, `notice`), stripping all `alan.yield.*`, `alan.mount.*`, `alan.settings.*`, and `alan.composer.submit` entries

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
`Alan.app` SHALL adopt `nsh-ui-sdk` Headless Parts (`use_*_parts`), `use_revealed_scope_unit`, and `AgentLayerStack` in owning view modules without regressing keyboard, overlay or agent-discovery behavior. Visual presentation (design system, navigator layout, appearance modes) is owned by `polish-alan-gui-pro-workbench`, which supersedes the earlier `Field` / `Swiss` and `hardware.rs` parity clause.

#### Scenario: Closed overlays remain offPage-discoverable and auto-reveal on act
- **WHEN** `Settings`, `Command Palette`, `Host Mount Picker`, or `Right Inspector` is closed and an `nsh-agent/0.3` caller snapshots with `includeOffPage: true` or acts on a nested child control
- **THEN** `use_revealed_scope_unit` keeps `offPage` metadata registered and synchronously mounts the target subtree during `AgentRegistry::act` settle steps without breaking normal UI `effect` reactivity

#### Scenario: Unified AgentLayerStack Escape cascade and RovingFocus preserve keyboard behavior
- **WHEN** the user opens layered overlays and navigates Quick Open results with arrow keys
- **THEN** `AgentLayerStack` dismisses the top-most dismissible layer in deterministic LIFO order on `Esc`, and arrow keys move through results and Enter activates the selected result
