# Tasks: `add-nsh-live-apps-runtime`

## 1. QuickJS `.nshpkg` Sandbox Host in `Alan.app`
- [ ] 1.1 Integrate `nsh` (`0.9+`) QuickJS `.nshpkg` host embedding into `apps/alan-gui` with zero ambient host FS/network grants.
- [ ] 1.2 Expose a capability-scoped `aP` JS/TSX bridge (`read`, `list`, `tail`, `write` gated by explicit path allowlist) to hosted `.nshpkg` apps.
- [ ] 1.3 Support `Ephemeral` (workstream-bound) and `Promoted` (project `.alan/apps/` or Quartermaster `q`) app lifecycles.

## 2. Dual Presentation Modes (Fusion + Project Tiling)
- [ ] 2.1 Implement Fusion Mode controls: dock live `.nshpkg` app in Canvas tab or pop out into an independent native OS window.
- [ ] 2.2 Implement Independent Canvas Mode (per-project multi-pane tiling grid with focus/zoom) while preserving pure `aP`, zero private DB, and no embedded PTY.

## 3. Bi-Directional `/mnt/ui/<app>` Semantic Bridge
- [ ] 3.1 Implement `UiBridgeFileServer` exposing `nsh-agent/0.3` (`snapshot.json`, `events`, `act`, fail-closed HMAC `confirmToken`) at `/mnt/ui/<app-id>/`.
- [ ] 3.2 Add E2E tests verifying human UI interaction triggers `/mnt/ui/<app>/events` and agent `act` writes honor `confirmToken` gating.

## 4. Authoring Gate & Dogfooded Starter `.nshpkg` Apps
- [ ] 4.1 Create `alan-live-app` authoring skill enforcing `nsh check && nsh test && nsh build` before launch.
- [ ] 4.2 Build and dogfood `workstreams-plan` (`.nshpkg`, TSX + `nsh-ui-sdk`) reading OpenSpec + Project Ledger + CoW status.
- [ ] 4.3 Build and dogfood `live-metrics` (`.nshpkg`, TSX + `nsh-ui-sdk`) reading `/mnt/metrics/*`.
- [ ] 4.4 Wire both starter apps as default-installed, uninstallable Quartermaster `q` `.nshpkg` packages.
