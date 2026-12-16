# Tasks: `add-nsh-live-apps-runtime`

> **Paused.** Preserve completed desktop work. See [entry conditions](proposal.md) before resuming.

## 1. Plan 9 `rio`-Style Alan Desktop OS UI (`Alan.app`)
- [x] 1.1 Build the system bar, creation and attention entry points, and a single Dock launcher with an unlabelled scroll map and hover descriptions.
- [x] 1.2 Implement a continuous tiled native desktop for Agents and on-demand Namespace, including view-only hide/close, reordering, resize, zoom, scoped session discovery and recovery.
- [ ] 1.3 Implement Fusion Mode pop-out / re-dock so any desktop window can become an independent macOS/Linux native OS window without interrupting its `aP` session.
- [ ] 1.4 Persist window frame/layout references only in `gui-prefs.json` while keeping zero private business DB, zero ambient daemon, and no embedded PTY.

## 2. QuickJS `.nshpkg` Sandbox Host in `Alan.app`
- [ ] 2.1 Integrate `nsh` (`0.9+`) QuickJS `.nshpkg` host embedding into `apps/alan-gui` using `nsh-core 0.9` capability sandboxing (`access.rs`) with zero ambient host FS/network grants.
- [ ] 2.2 Expose a capability-scoped `aP` JS/TSX bridge (`read`, `list`, `tail`, `write` gated by explicit path allowlist) to hosted `.nshpkg` apps.
- [ ] 2.3 Support `Ephemeral` (workstream-bound) and explicit project retention or personal installation through verified references app lifecycles.

## 3. Bi-Directional `/mnt/ui/<app>` Semantic Bridge
- [ ] 3.1 Implement `UiBridgeFileServer` exposing `nsh-agent/0.3` (`snapshot.json`, `query`, `events`, `act`, fail-closed HMAC `confirmToken`) at `/mnt/ui/<app-id>/`.
- [ ] 3.2 Add E2E tests verifying human UI interaction triggers `/mnt/ui/<app>/events` and agent `act` writes honor `confirmToken` gating.

## 4. Authoring Gate & Dogfooded Starter `.nshpkg` Apps
- [ ] 4.1 Create `alan-live-app` authoring skill enforcing `nsh check && nsh test && nsh build` before launching a window onto the Alan desktop.
- [ ] 4.2 Build and dogfood `workstreams-plan` (`.nshpkg`, TSX + `nsh-ui-sdk`) reading OpenSpec + Project Ledger + CoW status.
- [ ] 4.3 Build and dogfood `live-metrics` (`.nshpkg`, TSX + `nsh-ui-sdk`) reading `/mnt/metrics/*`.
- [ ] 4.4 Wire both starter apps as default-installed, uninstallable Quartermaster `q` `.nshpkg` packages.

## 5. Integration and recovery
- [ ] 5.1 Verify live focus, idle continuation and explicit historical recovery with duplicate PIDs, absent views and stale grants.
- [ ] 5.2 Test stale actions, forged confirmation, revoked sessions, version mismatch, resource limits and teardown on guest failure.
- [ ] 5.3 Exercise both starter apps from check to uninstall. Test changed artifacts, no implicit project activation, explicit sharing and intact service data.

## 6. Delivery

- [ ] 6.1 Run applicable platform tests, record unsupported environments, validate OpenSpec and quality, pass CI and resolve review on the final implementation commit.
- [ ] 6.2 After implementation merges, sync verified requirements to canonical specs and archive only once all obligations are met.
