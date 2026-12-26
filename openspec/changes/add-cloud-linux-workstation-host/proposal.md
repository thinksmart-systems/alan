# Self-Hosted Cloud Linux Workstation Host (L0)

## Why

[ADR-0072](../../../docs/adr/0072-single-instance-host-and-alan-anywhere.md) and
[ADR-0073](../../../docs/adr/0073-workstation-host-personal-root-and-reverse-terminal.md)
define a dedicated, always-on remote `Workstation Host` placement reached over
zero-account Iroh `aP` with optional primary-Mac `/mnt/term` Companion
projection. Running that placement on a headless cloud Linux VM (such as a
Google Cloud VM or any self-hosted Linux VPS) unlocks 24/7 Alan Anywhere for
both personal daily validation and self-hosting developers without introducing
an Alan Cloud account requirement into `alan9`.

Auditing the current Linux runtime surface revealed two concrete headless
execution blockers and one operational gap:

1. **`alan host serve` exits immediately under service supervisors**:
   `crates/alan/src/cli/host_serve.rs` binds shutdown to `stdin` EOF
   (`spawn_stdin_eof_signal`) so parent-owned desktop apps (`Alan.app`,
   `alan-app-sdk`) terminate their child cleanly. Under Linux `systemd`
   (`StandardInput=null`), `/dev/null` yields EOF immediately on startup.
2. **`/mnt/browser` fails on headless Linux hosts**:
   `crates/service-manager/src/browserfs/cdp_ws.rs` does not forward
   `ALAN_BROWSERFS_HEADLESS` into the confined `browser-fileserver`, and
   `crates/alan/src/cli/fileserver_browser.rs` neither reads
   `ALAN_BROWSERFS_HEADLESS` nor defaults to `--headless=new` when Linux has no
   `DISPLAY` or `WAYLAND_DISPLAY`.
3. **No reproducible self-hosted deployment template or L0 verification gate**:
   Provisioning an always-on Linux Workstation (`systemd` unit, `0600` stores,
   UDP/QUIC firewall rules, optional co-located `iroh-relay`, and cloud budget
   guardrails) is currently ad hoc, slowing real multi-device validation across
   Mac, Linux (`officelab`), and iOS.

## What Changes

- **Explicit supervisor-owned foreground lifecycle (`--no-stdin-eof`)**:
  - Add `--no-stdin-eof` to `alan host serve` (`crates/alan/src/cli/host_serve.rs`)
    so explicit service-supervisor launches (`systemd`) remain alive until
    `SIGINT`, `SIGTERM`, or `SIGHUP` while preserving the default stdin-EOF
    shutdown contract for `Alan.app` and `alan-app-sdk`.
- **Headless Linux `/mnt/browser` readiness**:
  - Add `ALAN_BROWSERFS_HEADLESS` to `BROWSER_FORWARDED_ENV_VARS` in
    `crates/service-manager/src/browserfs/cdp_ws.rs`.
  - Update `crates/alan/src/cli/fileserver_browser.rs` to resolve headless mode
    from `--headless`, `ALAN_BROWSERFS_HEADLESS` (explicit `true`/`false`
    override), or automatic headless fallback on Linux when both `DISPLAY` and
    `WAYLAND_DISPLAY` are absent.
- **Reproducible Self-Hosted Cloud Workstation package (`deploy/cloud-workstation/`)**:
  - Add minimal, auditable deployment assets for Linux `x86_64` and `aarch64`:
    `alan-workstation.service` (`systemd`), bootstrap/cloud-init script
    installing released `alan` binaries + Chromium + rootless container tooling,
    optional co-located `iroh-relay` configuration, and a Google Cloud (`gcloud`)
    provisioning + Budget Alert guide.
- **L0 live field verification & telemetry**:
  - Stand up a single-user GCP Linux Workstation within a $100/month budget,
    pair Mac, Linux (`officelab`), and iPhone (`alan-ios`), exercise remote
    `/mnt/browser` takeover, `/mnt/term` Companion revocation, directional
    `/mnt/peer` mounting (including Slowpage `/mnt/slowpage`), and collect 1–2
    weeks of latency/cost/utilization telemetry to inform future Product Plane
    work (ThinkSmart Cloud L1/L2) without coupling accounts into `alan9`.

## Capabilities

### New Capabilities

- `cloud-linux-workstation-host`: Defines headless Linux `/mnt/browser` mode
  resolution, reproducible self-hosted Linux Workstation deployment invariants
  (`systemd`, zero-account Ed25519 Host Store, optional self-hosted
  `iroh-relay`), and Product Plane sovereignty boundary.

### Modified Capabilities

- `alan-os-host-lifecycle`: Adds explicit `--no-stdin-eof` foreground lifecycle
  opt-in for supervisor-managed `alan host serve` instances while preserving
  default stdin-EOF ownership and prohibiting ambient background auto-spawning.

## Impact

- Extends **ADR-0072** (M2/M3/M4) and **ADR-0073** (Dedicated / Remote
  `Workstation Host` placement) with zero changes to `alan-kernel` or `alan-ap`.
- Affects `crates/alan/src/cli/host_serve.rs`,
  `crates/alan/src/cli/fileserver_browser.rs`,
  `crates/service-manager/src/browserfs/cdp_ws.rs`, and new deployment assets
  under `deploy/cloud-workstation/`.
- Explicitly **out of scope** for this change:
  - ThinkSmart Cloud L1 accounts, device directory, or Cloudflare R2 sync
    services (separate Product Plane architecture above `alan9` per ADR-0028 D10).
  - Slowpage multi-device Local-First sync (`slowpage/crates/library`, tracked
    in the `slowpage` repository).
  - Multi-tenant managed Cloud Workstation orchestration / billing (L2).
