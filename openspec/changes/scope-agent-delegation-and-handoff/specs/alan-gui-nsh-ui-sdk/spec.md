## MODIFIED Requirements

### Requirement: Alan aP remains sole kernel authority and exposes alan.session.focus discovery
`Alan.app` SHALL keep Alan's `aP` External Control Plane (`namespace.ap.sock`, `alan ns`, `alan rpc`, `alan mcp-serve`) as the sole kernel execution authority and SHALL expose a read-only `alan.session.focus` control via `StatusParts` for external orchestrator discovery and attachment.

#### Scenario: External orchestrator inspects alan.session.focus to attach over aP
- **WHEN** `Alan.app` has an active or selected project session and an external orchestrator queries `alan.session.focus` via `nsh-agent/0.3`
- **THEN** `alan.session.focus` returns read-only state containing `project_key`, `runtime_dir`, `agent_path`, `boot_id`, and `link_state`
- **AND** the external orchestrator can attach directly to `namespace.ap.sock` via `alan mcp-serve --attach`, `alan rpc --attach`, or `alan attach` without `Alan.app` duplicating runtime execution

#### Scenario: Kernel-mutating UI controls route strictly through aP and Host Command Plane
- **WHEN** an external caller needs to operate a Process
- **THEN** use the explicitly authorized aP connection for that boot and PID
- **AND** neither GUI socket can submit, decide requests, resume work or change permissions

### Requirement: Single AgentRegistry serves Channel A control.sock with app.json discovery and fail-closed guardrails
`Alan.app` SHALL initialize a single root `nsh-ui-sdk` `AgentRegistry` (`use_agent_root()`) and expose Channel A (`control.sock` + `app.json`) with `0o600` permissions, same-UID verification, owner and live-PID verification, exit cleanup, `ALAN_GUI_CONTROL_IPC=0` opt-out, presentation-only external actions, and secret redaction.

#### Scenario: Channel A binds control.sock and writes owner-verified app.json unless opted out
- **WHEN** `Alan.app` starts with `ALAN_GUI_CONTROL_IPC` unset or enabled versus `ALAN_GUI_CONTROL_IPC=0`
- **THEN** by default `Alan.app` creates a `0o700` per-user directory, binds `control.sock` with `0o600` permissions without clobbering any live listener, enforces same-UID peer verification, writes `app.json` (`0o600`) carrying `pid`, `uid`, `boot_id`, and socket paths, and unlinks its socket and `app.json` on clean exit
- **AND** when `ALAN_GUI_CONTROL_IPC=0` is set, `Alan.app` skips binding both Channel A and Channel B IPC listeners

#### Scenario: Guarded Channel A controls enforce fail_closed_confirm_policy two-phase confirmToken
- **WHEN** an external caller tries a privileged action over Channel A with or without a token
- **THEN** deny it before two-phase confirmation, even if the local SDK recognizes the token
- **AND** retain semantic inspection and allowed navigation

#### Scenario: Secret inputs redact values across snapshot, query, and observe
- **WHEN** a secret input (such as an API key or credential field) holds a non-empty value and is inspected via `snapshot`, `query`, or `observe`
- **THEN** the `AgentRegistry` replaces the exposed value with `nsh_ui_agent::REDACTED` (`[redacted]`) while preserving length/presence metadata as permitted by `nsh-ui-agent`
