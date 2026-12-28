## ADDED Requirements

### Requirement: System controls expose ordinary scoped `aP` FileServers
AlanOS SHALL project OS desktop and hardware capabilities—including window
management, security attestation, input, audio, network, power, display, and
clipboard—through ordinary `kind = "fileserver"` services mounted under
`/mnt/sys/*`. Unmounted `/mnt/sys/*` trees SHALL NOT exist in a Process
namespace, and every control write SHALL honor active mount grants, Context
Taint rules, and immediate lease revocation.

#### Scenario: Unprivileged Workstream cannot inspect or mutate desktop windows
- **WHEN** a Sandboxed Workstream starts without a `/mnt/sys/win` mount grant
- **THEN** `/mnt/sys/win` is absent from its namespace and attempts to enumerate
  or focus host windows fail closed

#### Scenario: Shell acts strictly as a `/mnt/sys/win` client
- **WHEN** `alan-gui` displays, focuses, or arranges external Wayland windows
  on AlanOS Desktop Edition
- **THEN** it reads and writes strictly through its mounted `/mnt/sys/win` tree
  without bypassing `aP` or embedding a PTY terminal emulator

### Requirement: Compositor and Shell remain isolated processes
The Wayland compositor (`niri` adapter or `alan-comp`) and `alan-gui` SHALL run
as separate OS processes so restarting `alan-gui` preserves open windows and
running Workstreams.

#### Scenario: Shell restart preserves active session
- **WHEN** `alan-gui` terminates or restarts during an active desktop session
- **THEN** open terminal windows, browsers, and running `alan9` Workstreams
  remain alive under the compositor and Host

### Requirement: Capture and Companion state enforce fail-closed Privacy Shield
When secure input cannot be observed on generic Wayland, `alan-gui` SHALL
suppress sensitive clipboard and screen exports. On `alan-comp`, the
compositor SHALL redact or skip sensitive and password-input surfaces during
frame composition and exclude the click-through overlay from capture outputs.

#### Scenario: Password window is absent from compositor screen capture
- **WHEN** a window is marked sensitive or holds an active password/pin
  `zwp_text_input_v3` focus on `alan-comp`
- **THEN** `ext-image-copy-capture-v1` and `/mnt/term/screen` receive a
  redacted or skipped region for that surface while human display remains intact

#### Scenario: Generic Wayland refuses to fake secure-input safety
- **WHEN** the Companion bridge runs under a compositor that does not attest
  active password-input state
- **THEN** it reports unknown/restricted status instead of falsely reporting
  secure input as inactive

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
