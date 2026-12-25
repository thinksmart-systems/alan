## ADDED Requirements

### Requirement: Headless Linux `/mnt/browser` resolves headless Chromium mode deterministically
The confined `browser-fileserver` package SHALL forward `ALAN_BROWSERFS_HEADLESS`
from the host environment, and `alan __fileserver-browser` SHALL resolve
Chromium headless launch mode with explicit precedence: `--headless` CLI flag,
explicit `ALAN_BROWSERFS_HEADLESS` boolean override, and automatic headless
fallback on Linux hosts where both `DISPLAY` and `WAYLAND_DISPLAY` are absent.

#### Scenario: Headless cloud Linux host launches isolated Chromium without a display server
- **WHEN** `alan __fileserver-browser` starts on Linux with neither `DISPLAY` nor `WAYLAND_DISPLAY` set and no explicit `ALAN_BROWSERFS_HEADLESS=0` override
- **THEN** it launches isolated Chromium with `--headless=new` against the Workstation-owned profile directory
- **AND** remote clients over Iroh `aP` can inspect snapshots and perform takeover viewport actions without local X11/Wayland

#### Scenario: Explicit `ALAN_BROWSERFS_HEADLESS` overrides display detection
- **WHEN** `ALAN_BROWSERFS_HEADLESS=1` is set on a host with a display, or `ALAN_BROWSERFS_HEADLESS=0` is set on a Linux host running under Xvfb
- **THEN** the confined `browser-fileserver` receives `ALAN_BROWSERFS_HEADLESS` and obeys the explicit operator override

### Requirement: Self-hosted Cloud Linux Workstation preserves zero-account sovereignty and isolated host stores
A self-hosted Cloud Linux Workstation SHALL run without a central account
service, persist its Ed25519 identity, peer allowlist, and credentials strictly
in `0600` Host Store paths on persistent storage, and expose remote entry solely
over mutually authenticated Iroh `aP`. Any account or sync service SHALL remain
in an optional Product Plane above `alan9`.

#### Scenario: Dedicated Linux cloud host pairs and serves multi-device clients without accounts
- **WHEN** an operator provisions a Linux VM with `alan-workstation.service` running `alan host serve --remote --no-stdin-eof` and pairs a Mac, a Linux desktop, and an iPhone via `alan remote pair`
- **THEN** all paired devices attach over mutually authenticated Iroh `aP` without an Alan Cloud account
- **AND** revoking any device immediately removes its public key, closes its transport, and terminates its remote Process lineage
