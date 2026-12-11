# Tasks: `add-nsh-live-apps-runtime`

## 1. Plan 9 `rio`-Style Alan Desktop OS UI (`Alan.app`)
- [ ] 1.1 Build the minimal OS Top Bar (project/space switcher, `alan9` status, active agent count, `Needs You` badge, aggregate token/cost gauge, `⌘K` launcher, and layout toggle).
- [ ] 1.2 Implement the native multi-window Desktop Canvas (`rio` layer) supporting drag, resize, z-order focus, double-click maximize, right-click desktop launcher, and one-click auto-tiling for Root/Workstream sessions, Namespace/Files inspector, and live `.nshpkg` apps.
- [ ] 1.3 Implement Fusion Mode pop-out / re-dock so any desktop window can become an independent macOS/Linux native OS window without interrupting its `aP` session.
- [ ] 1.4 Persist window frame/layout references only in `gui-prefs.json` while keeping zero private business DB, zero ambient daemon, and no embedded PTY.

## 2. QuickJS `.nshpkg` Sandbox Host in `Alan.app`
- [ ] 2.1 Integrate `nsh` (`0.9+`) QuickJS `.nshpkg` host embedding into `apps/alan-gui` using `nsh-core 0.9` capability sandboxing (`access.rs`) with zero ambient host FS/network grants.
- [ ] 2.2 Expose a capability-scoped `aP` JS/TSX bridge (`read`, `list`, `tail`, `write` gated by explicit path allowlist) to hosted `.nshpkg` apps.
- [ ] 2.3 Support `Ephemeral` (workstream-bound) and `Promoted` (project `.alan/apps/` or Quartermaster `q`) app lifecycles.

## 3. Bi-Directional `/mnt/ui/<app>` Semantic Bridge
- [ ] 3.1 Implement `UiBridgeFileServer` exposing `nsh-agent/0.3` (`snapshot.json`, `events`, `act`, fail-closed HMAC `confirmToken`) at `/mnt/ui/<app-id>/`.
- [ ] 3.2 Add E2E tests verifying human UI interaction triggers `/mnt/ui/<app>/events` and agent `act` writes honor `confirmToken` gating.

## 4. Authoring Gate & Dogfooded Starter `.nshpkg` Apps
- [ ] 4.1 Create `alan-live-app` authoring skill enforcing `nsh check && nsh test && nsh build` before launching a window onto the Alan desktop.
- [ ] 4.2 Build and dogfood `workstreams-plan` (`.nshpkg`, TSX + `nsh-ui-sdk`) reading OpenSpec + Project Ledger + CoW status.
- [ ] 4.3 Build and dogfood `live-metrics` (`.nshpkg`, TSX + `nsh-ui-sdk`) reading `/mnt/metrics/*`.
- [ ] 4.4 Wire both starter apps as default-installed, uninstallable Quartermaster `q` `.nshpkg` packages.
