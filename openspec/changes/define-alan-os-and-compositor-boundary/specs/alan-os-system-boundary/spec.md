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
The Wayland compositor (`niri` adapter or hidden resident `alan-comp`) and
`alan-gui` SHALL run as separate OS processes so restarting `alan-gui`
preserves open windows and running Workstreams.

#### Scenario: Shell restart preserves active session
- **WHEN** `alan-gui` terminates or restarts during an active desktop session
- **THEN** open terminal windows, browsers, and running `alan9` Workstreams
  remain alive under the compositor and Host
- **AND** under `alan-comp`, the compositor's built-in horizontal fallback
  strip keeps windows usable and hotkeys active until `alan-gui` reconnects
  and re-attaches surviving `Target::ExternalWindow` tiles automatically

### Requirement: AlanOS Desktop hosts external Wayland windows as Texture-in-Tile `Board` tiles
On AlanOS Desktop Edition with `alan-comp`, `alan-gui` SHALL present a single
full-screen `Board` hosting external Wayland windows as
`Target::ExternalWindow` tiles via `nsh-platform-linux::NativeComponent`
(`DMA-BUF` via `SCM_RIGHTS` or `wl_shm` fallback) over a Shell-only `0600`
surface frame channel (`$XDG_RUNTIME_DIR/alan/sys/sys-surface-bridge.sock`),
while `/mnt/sys/*` remains the sole `aP` control and security contract.

#### Scenario: External Wayland window renders seamlessly inside unified `Board`
- **WHEN** an external Wayland application (`foot`, browser, editor, or
  `.nshpkg` Live App) maps a toplevel window under `alan-comp`
- **THEN** `alan-comp` exports its live `DMA-BUF` (or `wl_shm` fallback) frame
  over the Shell-only `0600` surface frame socket into `Board`'s
  `Target::ExternalWindow(win_id)` tile (`gdk::DmabufTextureBuilder` /
  `gdk::MemoryTexture`) without cross-process cutout scroll desync
- **AND** the tile shares `Board`'s horizontal strip, `TILE_RADIUS`, shadows,
  drag-to-resize, `open_from` pairing, and Overview while routing focused
  pointer, keyboard, scroll, and IME input back to `alan-comp`

#### Scenario: Agent namespaces cannot access the Shell-only surface frame channel
- **WHEN** a Sandboxed Workstream or Agent runs on AlanOS Desktop Edition
- **THEN** `$XDG_RUNTIME_DIR/alan/sys/sys-surface-bridge.sock` is `0600` and
  is never mounted into any Agent namespace
- **AND** all Agent/CLI window and security operations continue flowing
  exclusively through granted `/mnt/sys/*` FileServers with compositor-enforced
  Privacy Shield redaction and optional Direct Scanout bypass for maximized
  external windows

### Requirement: AlanOS provides flicker-free boot, unified greeter, and compositor-enforced session lock
AlanOS Desktop Edition SHALL provide flicker-free Plymouth handover into a
unified NSH greeter and `ext-session-lock-v1` lock surface hosted by
`alan-comp`, with optional single-password LUKS2-to-session unlock on
single-user No-TPM2 hosts.

#### Scenario: Flicker-free Plymouth handover into unified `alan-greeter` and `ext-session-lock-v1`
- **WHEN** `alan-os-desktop` boots with `quiet splash vt.global_cursor_default=0`
  and the `#0c0e11` `alan-os` Plymouth theme
- **THEN** Plymouth retains the splash via `plymouth deactivate` /
  `--retain-splash` until `alan-comp --greeter` presents its first frame
- **AND** `alan-greeter` runs under the isolated `greeter` UID speaking
  `GREETD_SOCK` (zero GNOME/Qt dependencies, discreet `niri` fallback toggle),
  and the exact same UI locks all outputs via `ext-session-lock-v1` while
  setting `/mnt/sys/security/lock_state = locked`

#### Scenario: Single-user No-TPM2 host supports single-password LUKS2 unlock into `Board`
- **WHEN** a single-user No-TPM2 host (such as Apple Silicon M1 Pro / Asahi)
  enables optional `greetd` `initial_session` handover
- **THEN** the user enters their strong disk passphrase once in the matching
  Alan Plymouth prompt and transitions smoothly into `Board` without a second
  password prompt on boot, while `ext-session-lock-v1` locks the session on
  sleep and idle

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
AlanOS SHALL build `alan-os-workstation` (headless) and `alan-os-desktop`
(compositor + `alan-gui`) from one shared assembly pipeline reused across
`fedora-bootc` (`--mode image`) and Fedora Minimal / M1 Pro Asahi hosts
(`--mode host`), separating OS updates from Quartermaster (`q`) and `.nshpkg`
packages.

#### Scenario: Default AlanOS Workstation mount uses structural allowlisting
- **WHEN** `alan-os-desktop` boots a fresh user profile with default settings
- **THEN** `Host Store/workstation.toml` sets
  `allowed_subpaths = ["Projects", "Documents", "Notes"]` so `/mnt/workstation`
  and OS sandbox tool mounts expose only `~/Projects`, `~/Documents`, and
  `~/Notes` rather than all of `$HOME`
- **AND** expanding `/mnt/workstation` to `$HOME` keeps the full Linux Layer 1
  Secret Guard exclusions active

#### Scenario: OS substrate and atomic update/rollback verify end-to-end
- **WHEN** AlanOS images are built from `Containerfile` and deployed onto Btrfs
  storage via `bootc`
- **THEN** `usr/lib/bootc/kargs.d/10-alan-os-security.toml` keeps Landlock ABI
  v4+ active, `sysusers.d/alan-os.conf` grants `m alan kvm` alongside `libkrun`
  and `libkrunfw`, `storage-layout.toml` defines shared-superblock Btrfs
  subvolumes (`@`, `@home`, `@var-lib-alan`) for `FICLONE` and LUKS2 with a
  mandatory `systemd-recovery` keyslot
- **AND** `verify-bootc-update-rollback.sh` confirms atomic `bootc switch`
  advances the booted OCI digest while preserving the rollback slot, and
  `bootc rollback` restores the exact previous booted digest across reboots

#### Scenario: Shared assembly reuses manifests and preserves Asahi boot stack without baking keys
- **WHEN** `assemble-alan-os.sh` runs in `--mode image` from `Containerfile`
  or in `--mode host` on Fedora Minimal / Apple Silicon M1 Pro Fedora Asahi
  Minimal
- **THEN** both paths consume the same `packages/{workstation,desktop}.txt`
  manifests and `rootfs/` systemd units with zero duplication
- **AND** `--mode image` never bakes a static `secrets.key` into container
  layers
- **AND** `--mode host` on Fedora Asahi preserves `asahi-*`, `m1n1`, and
  `u-boot` kernel/bootloader packages untouched

#### Scenario: Enrollment fails closed on missing required TPM2 and discloses No-TPM2 SessionEnvelope truthfully
- **WHEN** `enroll-disk-and-creds.sh` runs with `--tpm2-mode required` on a
  host lacking `/dev/tpmrm0`
- **THEN** enrollment fails closed without downgrading from `HardwareSealed`
- **WHEN** enrollment runs with `--tpm2-mode disabled` (or `auto` without
  `/dev/tpmrm0`, such as Apple Silicon M1 Pro)
- **THEN** it retains the LUKS2 passphrase plus mandatory `--recovery-key` slot,
  generates a host-local `0600` `>=32`-byte key file, configures
  `ALAN_CREDENTIAL_BACKEND=envelope` and
  `ALAN_OS_TPM2_POSTURE=absent_session_envelope` (`SessionEnvelope`), never
  fakes `HardwareSealed`, and never falls back to `org.freedesktop.secrets`

#### Scenario: Optional 16K-page verification reports hardware capability truthfully
- **WHEN** `verify-host.sh --check-16k-pages --json` inspects a host or staged
  root
- **THEN** it checks `PAGESIZE=16384`, GTK4/`memfd` SHM readiness, and
  `alan-gui.service` restart isolation without killing the active session
- **AND** the 16K-host `libkrun`/KVM probe emits `PASS`, `SKIP`, or
  `UNSUPPORTED_16K_KVM` truthfully without claiming unverified 16K microVM
  support
