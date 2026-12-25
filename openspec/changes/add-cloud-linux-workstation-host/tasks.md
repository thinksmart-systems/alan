# Tasks: Self-Hosted Cloud Linux Workstation Host (L0)

## 1. Headless Linux Runtime Readiness (Small PR #1)

- [x] 1.1 Add `--no-stdin-eof` to `HostServeArgs` in `crates/alan/src/cli/host_serve.rs` so supervisor-managed launches ignore stdin EOF while preserving default stdin-EOF shutdown for `Alan.app` and `alan-app-sdk`.
- [x] 1.2 Add unit and integration tests covering both default stdin-EOF shutdown and `--no-stdin-eof` persistence + `SIGTERM` clean shutdown; verify `alan --help` stays within the 4,000-byte budget.
- [x] 1.3 Add `ALAN_BROWSERFS_HEADLESS` to `BROWSER_FORWARDED_ENV_VARS` in `crates/service-manager/src/browserfs/cdp_ws.rs` and implement precedence (`--headless` -> `ALAN_BROWSERFS_HEADLESS` -> Linux missing `DISPLAY`/`WAYLAND_DISPLAY` auto-headless) in `crates/alan/src/cli/fileserver_browser.rs`.
- [x] 1.4 Add behavior-driven unit tests for `fileserver_browser` headless resolution and `configure_browser_fileserver_grant` env forwarding.
- [ ] 1.5 Run `just openspec-check`, `just quality`, and targeted `cargo test` suites; open PR and pass CI + `@codex review`.

## 2. Self-Hosted Deployment Package & GCP Runbook (Small PR #2)

- [x] 2.1 Add `deploy/cloud-workstation/alan-workstation.service` (`systemd` unit for dedicated non-root `alan` user with `--remote --no-stdin-eof --no-auto-mount` and persistent data volume paths).
- [x] 2.2 Add `deploy/cloud-workstation/bootstrap.sh` installing released `alan` Linux binary (`x86_64`/`aarch64` auto-detect), distro Chromium, rootless container runtime, and `0600` store directories.
- [x] 2.3 Add optional co-located `iroh-relay` + TLS config template (`deploy/cloud-workstation/iroh-relay/`) and firewall rules (UDP direct QUIC + TCP 443 relay).
- [x] 2.4 Add `deploy/cloud-workstation/README.md` with reproducible `gcloud` provisioning commands (covering On-Demand `e2-standard-2` / `t2a-standard-2` and opt-in Spot trade-offs), Budget Alert setup, initial pairing, and backup/rollback steps.

## 3. L0 Live Field Verification on Google Cloud

- [ ] 3.1 Provision the L0 GCP Linux Workstation within the $100/month credit budget, attach persistent disk, configure Budget Alerts ($50/$80/$95), and verify `alan-workstation.service` survives reboot and clean `systemctl restart`.
- [ ] 3.2 Pair MacBook, `officelab`, and iPhone (`alan-ios`) via `alan remote pair`; measure direct UDP vs self-hosted `iroh-relay` latency across Wi-Fi and cellular networks (feeding live verification evidence back into M2/M3/Phase C checklists).
- [ ] 3.3 Verify `/mnt/browser` headless isolated Chromium and remote human takeover viewport from `Alan.app`.
- [ ] 3.4 Verify Mode A + Mode B fusion: activate primary-Mac `/mnt/term` Companion against the GCP Workstation and confirm immediate revocation on toggle-off, lock, idle timeout, and Takeover.
- [ ] 3.5 Verify directional `/mnt/peer` mount from the GCP Workstation or `officelab` to Mac's `/mnt/slowpage` (semantic query + atomic SQLite reply write).
- [ ] 3.6 Run 1–2 weeks of real daily usage, recording CPU/RAM watermark, GCP bill breakdown, and network reliability to size follow-on specs (Slowpage Local-First Sync & ThinkSmart Cloud L1/L2).
