# Tasks

## 1. Phase 0 — OpenSpec Design & Offline `nsh 0.8.0` Static Preview (`apps/alan-gui/`)
- [x] 1.1 Read `docs/adr/0064-file-tree-native-alan-gui-direction.md`, M3 (`apps/m3-nsh/`), Slowpage (`spikes/shell/`), and installed `nsh 0.8.0 (9a8afff)` CLI templates.
- [x] 1.2 Author `openspec/changes/add-file-tree-native-alan-gui/` (`proposal.md`, `design.md`, `tasks.md`, `specs/file-tree-native-alan-gui/spec.md`) capturing ownership invariants, three-zone + `⌘K` mapping, `aP` state-bridge contract, runtime gaps, and Phase 0–3 gates.
- [x] 1.3 Scaffold standalone macOS pure-Rust `apps/alan-gui/` preview (`Cargo.toml`, `Cargo.lock`, `nsh.json`, `README.md`, `src/{main,lib,navigation,canvas,inspector,palette,projection,components}.rs`) with illustrative fixtures only, keeping root `Cargo.toml`, `Cargo.lock`, and `crates/` unmodified.
- [x] 1.4 Verify offline compilation and gates: `cargo check --offline --locked`, `cargo test --offline --locked`, `CARGO_NET_OFFLINE=true nsh check`, `openspec validate --changes --strict`, `scripts/check-openspec-current-surfaces.sh`, and root Rust source/architecture/host-boundary scripts.

## 2. Phase 1 — Live `aP` Client Wiring & HITE Workbench (Future)
- [ ] 2.1 Verify `AgentActorView::Client` bounds, `ProcessReference { boot_id, pid }`, and per-instance attach runtime-dir exposure in `crates/os-host`.
- [ ] 2.2 Implement `ap_client`, `projection` reducer, and bounded `ProjectionFrame` / `UiIntent` worker bridge inside `apps/alan-gui/` backed exclusively by owner `aP` files.
- [ ] 2.3 Wire `Needs You`, `Inbox`, `Projects`, Root + Workstreams receipts/plans, Diff/Action cards, Host Mount grant confirmation, and external `alan attach --runtime-dir <dir> --agent <path>`.
- [ ] 2.4 Validate dual-project fixture isolation, concurrent GUI + TUI resolution, and close-window detach vs App quit shutdown semantics.

## 3. Phase 2 & Phase 3 — `alan9` Extensions & Native macOS Release Gate (Future)
- [ ] 3.1 Wire `memfs` evidence navigation/proposals, Checkpoint branch/fork controls, and Quartermaster `q` / `/mnt/llm` governance surfaces over owner contracts.
- [ ] 3.2 Execute native macOS window acceptance (keyboard/IME/focus/accessibility, narrow layout, long evidence streams, and standalone bundle verification) before packaging `Alan.app`.
