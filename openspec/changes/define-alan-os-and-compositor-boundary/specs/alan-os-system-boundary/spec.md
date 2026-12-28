## ADDED Requirements

### Requirement: System controls expose ordinary scoped `aP` FileServers
AlanOS SHALL project OS primitives via independent `/srv/sys-<domain>` services
mounted at `/mnt/sys/{win,security,input,clipboard,display,audio,net,power}`
across two fault domains (compositor vs. system-host). Each domain SHALL expose
read-only JSON `status`, metadata-only NDJSON `events`, and commit-on-clunk
`ctl` (`:ro` fails at `open` with `NoAccess`). `/mnt/desktop` and `/mnt/term`
SHALL consume `/mnt/sys/*` as governed Agent surfaces.

#### Scenario: Unprivileged Workstream cannot inspect or mutate desktop windows
- **WHEN** a Sandboxed Workstream starts without a `/mnt/sys/win` mount grant
- **THEN** `/mnt/sys/win` is absent from its namespace and attempts to enumerate
  or focus host windows fail closed

#### Scenario: Shell acts strictly as a `/mnt/sys/win` client
- **WHEN** `alan-gui` displays, focuses, or arranges external Wayland windows
  on AlanOS Desktop Edition
- **THEN** it reads and writes strictly through its mounted `/mnt/sys/win` tree
  without bypassing `aP` or embedding a PTY terminal emulator

#### Scenario: Clipboard events and network status never leak secrets
- **WHEN** a client subscribes to `/mnt/sys/clipboard/events` or reads
  `/mnt/sys/net/status`
- **THEN** clipboard events carry only sequence and sensitivity metadata
  (never plaintext) and `/mnt/sys/net/status` omits Wi-Fi PSKs, VPN keys, and
  802.1X credentials

### Requirement: Compositor and Shell remain isolated processes
The Wayland compositor (`niri` adapter or `alan-comp`) and `alan-gui` SHALL run
as separate OS processes so restarting `alan-gui` preserves open windows and
running Workstreams.

#### Scenario: Shell restart preserves active session
- **WHEN** `alan-gui` terminates or restarts during an active desktop session
- **THEN** open terminal windows, browsers, and running `alan9` Workstreams
  remain alive under the compositor and Host

### Requirement: Capture and Companion state enforce fail-closed Privacy Shield
`DesktopPlatform` and `alan-gui` SHALL model secure input via
`SecureInputState { Inactive, Active, Unverifiable }`. `Unverifiable` SHALL
block sensitive capture by default unless a non-persistent per-session opt-in
(cleared on lock, sleep, idle, Takeover, or restart) is active. On `alan-comp`,
Privacy Shield SHALL redact sensitive/password surfaces during composition and
return `SecretRedacted`.

#### Scenario: Password window is absent from compositor screen capture
- **WHEN** a window is marked sensitive or holds an active password/pin
  `zwp_text_input_v3` focus on `alan-comp`
- **THEN** `/mnt/sys/win/windows/<id>/snapshot.png` returns `SecretRedacted`
  and `ext-image-copy-capture-v1` / `/mnt/term/screen` receive a redacted or
  skipped region while human display remains intact

#### Scenario: Generic Wayland refuses to fake secure-input safety
- **WHEN** the Companion bridge or `UnavailableDesktopPlatform` runs without
  compositor secure-input attestation
- **THEN** it reports `SecureInputState::Unverifiable` and blocks sensitive
  clipboard/screen capture unless an explicit non-persistent session opt-in is
  active (while still blocking `x-kde-passwordManagerHint` and sensitive apps)

### Requirement: Linux Companion driver prefers `aP` `/mnt/sys/*` with pure-Rust Wayland fallback
`apps/alan-gui/src/companion/platform_linux` SHALL route Linux Companion hooks
through a `LinuxCompanionDriver` trait that selects `SysFsCompanionDriver`
(pure `aP` over `/mnt/sys/*`) when mounted and falls back to a pure-Rust
`DirectWaylandDriver` (`zbus` + `wayland-client` / `wlr-layer-shell-v1`, zero
C `gtk4-layer-shell` bindings) on standalone Linux desktops, reporting explicit
`HidIdleSource` provenance.

#### Scenario: Switching `niri` to `alan-comp` upgrades overlay without GUI contract changes
- **WHEN** `/mnt/sys/security/status` switches `native_overlay_supported` from
  `false` (`niri`) to `true` (`alan-comp`)
- **THEN** `SysFsCompanionDriver` switches overlay synchronization from local
  `wlr-layer-shell-v1` to `/mnt/sys/security/ctl` with no changes to Companion
  state or `aP` callers

### Requirement: Host credentials use pluggable `CredentialBackend` with explicit trust levels
Host adapters SHALL manage secrets through `CredentialBackend`, keeping
`revoked` tombstones, atomic replacement, and `O_NOFOLLOW` safety while hiding
raw secrets from Connection Service and model context. AlanOS SHALL default to
hardware-sealed envelope encryption (`secrets.enc`) rather than shared
`org.freedesktop.secrets`, and lower-trust backends SHALL disclose their trust
level.

#### Scenario: Revoked credential stays unavailable across restarts
- **WHEN** a user deletes a credential through `CredentialBackend` and the Host
  restarts
- **THEN** its `revoked` tombstone blocks fallback resolution from another
  backend until the user saves a new credential

#### Scenario: Shared Secret Service is not the default AlanOS store
- **WHEN** AlanOS Desktop Edition stores a provider API key
- **THEN** it encrypts the key in Host-private envelope storage rather than
  publishing it to a same-UID enumerable Secret Service collection

### Requirement: Immutable dual-SKU images separate OS updates from Quartermaster packages
AlanOS SHALL build both `alan-os-workstation` (headless) and `alan-os-desktop`
(compositor + `alan-gui`) from a shared immutable `bootc` base with Btrfs
(`FICLONE`), KVM/`libkrun`, Landlock, and `LUKS2 + TPM2` disk protection. OS
root updates SHALL remain separate from Quartermaster (`q`) capability packages
and `.nshpkg` Live Apps.

#### Scenario: Default AlanOS Workstation mount uses structural allowlisting
- **WHEN** `alan-os-desktop` boots a fresh user profile with default settings
- **THEN** `/mnt/workstation` mounts only designated workspace directories
  (`~/Projects`, `~/Documents`, `~/Notes`) rather than all of `$HOME`
- **AND** expanding `/mnt/workstation` to `$HOME` keeps the full Linux Layer 1
  Secret Guard exclusions active
