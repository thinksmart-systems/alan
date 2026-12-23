## ADDED Requirements

### Requirement: Desktop FileServer mediates GUI observation and Accessibility actions with visible presence
Alan SHALL provide `/srv/desktop` (mounted at `/mnt/desktop` and reused for
`/mnt/term/ui/<app>`) exposing `status`, `ctl`, `windows/`, `screen`, and
`apps/<id>/{meta.json,snapshot,act,ctl}` over `aP`. It SHALL prefer
`nsh-agent/0.3` semantic bridges where available, enforce per-app allowlists,
show a click-through visible overlay while acting, gate sensitive system and
credential surfaces, and halt immediately on Takeover.

#### Scenario: Desktop FileServer prefers nsh-agent semantic bridge for nsh apps
- **WHEN** an allowlisted app exposes an `nsh-agent/0.3` semantic bridge and `Personal` Root reads `apps/<id>/snapshot` or writes to `apps/<id>/act`
- **THEN** `/mnt/desktop` serves structured semantic snapshots and routes actions through the `nsh-agent/0.3` bridge rather than blind pixel clicking

#### Scenario: Unallowlisted or security-sensitive apps fail closed or yield to human
- **WHEN** an Agent attempts to read or click an app not in the explicit per-app allowlist, or targets System Settings, Keychain Access, or a password manager
- **THEN** `/mnt/desktop` rejects the unallowlisted app fail-closed and routes sensitive system/credential actions to explicit human Yield

#### Scenario: Visible presence overlay and instant Takeover protect live desktop use
- **WHEN** `/mnt/desktop` executes an allowlisted GUI action and the user invokes the Takeover hotkey
- **THEN** a click-through visual indicator is displayed while actuation is active, suspends automatically during secure input, and stops all pending UI events immediately upon Takeover
