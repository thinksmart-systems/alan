# Design: Self-Hosted Cloud Linux Workstation Host (L0)

## Context

`alan9` already implements the entire protocol stack required for an always-on
cloud Workstation:

- Canonical single-instance `alan host serve --remote` over Iroh QUIC
  (`alan/ap/1` + `alan/pair/1`, ADR-0072 M1–M2).
- Bidirectional peer mounting (`/mnt/peer/<alias>` and `/mnt/term/<name>`,
  ADR-0072 M4) and two-tier primary-Mac Companion projection (ADR-0073 Phase C).
- Root Agent on the Workstation Host with Two-Layer Secret Guard, JIT RO Leases,
  `context_tainted` egress gating, and `/mnt/browser` with remote takeover
  viewport (ADR-0073 Phases A–B).
- Cross-platform Linux `x86_64-unknown-linux-gnu` and
  `aarch64-unknown-linux-gnu` release builds (`.github/workflows/_release-build.yml`)
  and file-backed `0600` `SecretStore` (`crates/os-host/src/secret_store.rs`)
  with zero desktop keyring requirement on headless Linux.

This design closes the small remaining headless Linux gaps and establishes a
reproducible self-hosted cloud deployment (validated first on Google Cloud).

## Goals / Non-Goals

**Goals:**
- Run `alan host serve --remote --no-stdin-eof` cleanly under Linux `systemd`
  with deterministic signal-driven checkpointing and shutdown.
- Ensure `/mnt/browser` works reliably on headless Linux VMs with isolated
  persistent Chromium and remote human takeover from `Alan.app`.
- Support both `x86_64` and `aarch64` Linux cloud hosts with optional
  co-located `iroh-relay` for low-latency East Asia / restricted-firewall
  connectivity.
- Keep zero-account self-hosting first-class while collecting real telemetry to
  size future Product Plane services (L1 sync/relay, L2 managed Workstations).

**Non-Goals:**
- No account login, cloud control plane, or multi-tenant orchestration inside
  `alan9`.
- No implicit ambient daemon auto-spawned by `alan`, `Alan.app`, or
  `alan-app-sdk`.
- No nested KVM requirement on cost-optimized cloud VMs (the cloud VM itself is
  the outer hardware isolation boundary; inner Workstreams use rootless OCI or
  Linux OS sandboxing).
- No serving bulk Slowpage book binaries over GCP Compute Engine egress (bulk
  multi-device reader sync belongs in Slowpage's Local-First R2/S3 blob +
  SQLite oplog architecture).

## Decisions

### 1. Explicit `--no-stdin-eof` on `alan host serve`
- **Problem**: `crates/alan/src/cli/host_serve.rs` spawns `spawn_stdin_eof_signal()`
  unconditionally, which exits immediately when `systemd` attaches
  `StandardInput=null`.
- **Decision**: Add `--no-stdin-eof` to `HostServeArgs`.
  - When omitted (default), behavior is unchanged: stdin EOF still triggers
    graceful shutdown so `Alan.app` and `alan-app-sdk` keep strict
    parent-owned child lifetimes.
  - When `--no-stdin-eof` is explicitly passed, `serve_host_with_config` awaits
    a pending future for the EOF slot and exits cleanly on `SIGINT`, `SIGTERM`,
    or `SIGHUP` (flushing durable checkpoints and tearing down children).
  - Keep CLI help within the 4,000-byte help budget.

### 2. Headless Linux Resolution in `/mnt/browser`
- **Problem**: `BROWSER_FORWARDED_ENV_VARS` in
  `crates/service-manager/src/browserfs/cdp_ws.rs` does not forward
  `ALAN_BROWSERFS_HEADLESS`, and `crates/alan/src/cli/fileserver_browser.rs`
  only inspects `args.headless`. On a headless Linux server (`DISPLAY` and
  `WAYLAND_DISPLAY` unset), Chromium fails to launch without `--headless=new`.
- **Decision**:
  - Add `"ALAN_BROWSERFS_HEADLESS"` to `BROWSER_FORWARDED_ENV_VARS`.
  - Resolve `headless: bool` in `crates/alan/src/cli/fileserver_browser.rs` with
    deterministic precedence:
    1. `--headless` CLI flag -> `true`.
    2. `ALAN_BROWSERFS_HEADLESS` env var when set -> parse explicit truthy
       (`1|true|yes`) or falsy (`0|false|no`) value (allowing explicit opt-out
       under Xvfb/virtual display).
    3. Otherwise, on `target_os = "linux"`, default to `true` when both
       `DISPLAY` and `WAYLAND_DISPLAY` are empty/unset; `false` otherwise.
  - Preserve full isolation: no `~/Library` or primary browser scraping, and
    remote human takeover continues over existing `/mnt/browser` CDP screenshot
    and input actions in `Alan.app`.

### 3. Self-Hosted Linux Workstation Topology (`deploy/cloud-workstation/`)
- **Service supervision**: Run `alan` under a dedicated non-root Linux user
  (`alan`) managed by `systemd`:
  - `ExecStart=/usr/local/bin/alan host serve --remote --no-stdin-eof --no-auto-mount`
  - `Restart=on-failure`, `RestartSec=5`, `KillSignal=SIGTERM`, `TimeoutStopSec=30`
  - Explicit `XDG_DATA_HOME` / `HOME` on the attached persistent data disk so
    `System Store`, `Host Store`, `workstations/`, and isolated Chromium profile
    survive OS disk replacement.
- **Networking & optional co-located `iroh-relay`**:
  - Open inbound UDP (for Iroh QUIC direct hole-punching / static endpoint) and
    optional TCP `443` if co-hosting stateless `iroh-relay` behind Caddy/TLS.
  - Keep `alan` local Unix sockets (`namespace.ap.sock`) private (`0600`) inside
    the `alan` user runtime directory; zero unauthenticated HTTP control ports.
- **Provider credentials on cloud Linux**:
  - Support Vertex AI (native GCP ADC / service account or API key), OpenRouter,
    or headless OAuth redirect paste via `alan connection`, stored strictly in
    `Host Store` (`0600`).
- **GCP L0 Baseline Sizing (inside $100/month credit)**:
  - **Value On-Demand (East Asia low latency)**:
    - `t2a-standard-2` (2 dedicated Ampere ARM64 vCPU, 8 GiB RAM,
      `asia-southeast1` Singapore, ~$56/mo compute) using native
      `aarch64-unknown-linux-gnu` release builds, **or**
    - `e2-standard-2` (2 vCPU, 8 GiB RAM, `asia-east1` Taiwan, ~$58/mo compute)
      for `x86_64` maximum compatibility.
  - **Higher Compute within $100 (trade-offs)**:
    - `e2-custom-4-8192` (4 vCPU, 8 GiB RAM, `us-west1` Oregon, ~$75–$80/mo
      compute; higher East Asia RTT but 2× CPU), or
    - Spot VM (`t2a-standard-4` Spot 4C16G Singapore ~$47–$50/mo, or
      `n2-standard-4` Spot 4C16G Taiwan ~$75–$79/mo with nested KVM) only if
      preemption-tolerant checkpoint restarts are acceptable.
  - Always attach a separate persistent data disk (50 GB `pd-balanced`,
    ~$6.5/mo) and configure GCP Budget Alerts ($50 / $80 / $95).

### 4. Product Plane Boundary (Preparation for ThinkSmart L1 & L2)
- Keep `alan9` strictly zero-account.
- Every artifact in `deploy/cloud-workstation/` serves two roles:
  1. Official zero-cost self-hosting path for developers (BYO-VPS).
  2. Reference base image for future L2 Managed Cloud Workstations orchestrated
     by an external Product Plane (Cloudflare Control Plane + L1 ThinkSmart
     account/relay/R2 sync).

## Risks / Trade-Offs

- **Chromium on Linux `aarch64` (`t2a`)**: Debian/Ubuntu ship `chromium` for
  `arm64`, whereas official Google Chrome `.deb` is `amd64`-only. The bootstrap
  script should install distro `chromium` (or Playwright Chromium) cleanly on
  both architectures and verify `ALAN_BROWSERFS_CHROMIUM_BIN`.
- **GCP egress cost**: Compute Engine egress is metered per GB. Keep bulk
  media/book sync off GCP VM egress (route Slowpage bulk blobs through
  Cloudflare R2 in the separate Slowpage sync design).
- **Spot VM preemption**: Spot VMs offer dramatic compute/dollar savings but
  break strict 24/7 uninterrupted turn execution; default the recommended
  template to On-Demand with Spot documented as an explicit opt-in trade-off.
