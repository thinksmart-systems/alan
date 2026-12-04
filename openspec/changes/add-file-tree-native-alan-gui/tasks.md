# Tasks

## 1. Phase 0 — OpenSpec Design & Offline `nsh 0.8.0` Static Preview (`apps/alan-gui/`)
- [x] 1.1 Read `docs/adr/0064-file-tree-native-alan-gui-direction.md`, M3 (`apps/m3-nsh/`), Slowpage (`spikes/shell/`), and installed `nsh 0.8.0 (9a8afff)` CLI templates.
- [x] 1.2 Author `openspec/changes/add-file-tree-native-alan-gui/` (`proposal.md`, `design.md`, `tasks.md`, `specs/file-tree-native-alan-gui/spec.md`) capturing ownership invariants, three-zone + `⌘K` mapping, `aP` state-bridge contract, runtime gaps, and Phase 0–3 gates.
- [x] 1.3 Scaffold standalone macOS pure-Rust `apps/alan-gui/` preview (`Cargo.toml`, `Cargo.lock`, `nsh.json`, `README.md`, `src/{main,lib,navigation,canvas,inspector,palette,projection,components}.rs`) with illustrative fixtures only, keeping root `Cargo.toml`, `Cargo.lock`, and `crates/` unmodified.
- [x] 1.4 Verify offline compilation and gates: `cargo check --offline --locked`, `cargo test --offline --locked`, `CARGO_NET_OFFLINE=true nsh check`, `openspec validate --changes --strict`, `scripts/check-openspec-current-surfaces.sh`, and root Rust source/architecture/host-boundary scripts.

## 2. Phase 1 — Live `aP` Client Wiring & HITE Workbench
- [x] 2.1 Verify `AgentActorView::Client` bounds (writes limited to `io/input`, `machine/ctl`, `requests/<id>/response`; `/proc` read-only) and per-instance runtime-dir exposure: every foreground `alan` serves `<runtime-dir>/Alan OS/namespace.ap.sock` + `host.json`; no registry exists, so the GUI lists validated `alan-*` runtime dirs and attaches only on explicit selection.
- [x] 2.2 Implement the aP client (`client.rs`: `attach_client` handshake + boot-id check), pure projections (`model.rs`), explicit discovery (`discovery.rs`) and a worker↔UI bridge (`worker.rs`: Tokio thread, `Intent`/`Update`, events-as-hints with coalesced bounded re-reads) inside `apps/alan-gui/`, depending only on `alan-ap`, `alan-shell`, `alan-agent-protocol`.
- [~] 2.3 Wired: `Needs You` across attachments, confirmation / single-question / free-text decision cards with namespace citations, Root transcript (Tape + live `io/output`), plan, Action receipts, X-Ray (activity, queue, usage, budget caps, grants), submit/steer/stop, and `alan attach --runtime-dir <dir> --agent <path>` copy. Open: `Inbox`, Ledger `Projects`, Workstream focus, Diff evidence, multi-field forms, Host Mount confirmation (Host native command plane, not aP).
- [~] 2.4 Verified live: GUI write path and concurrent resolution (a request answered by another client clears from Needs You), detach leaves the terminal instance running. Open: dual-project fixture isolation test and an EmbeddedAlan host-managed quit/shutdown path.

## 3. Phase 2 & Phase 3 — `alan9` Extensions & Native macOS Release Gate (Future)
- [ ] 3.1 Wire `memfs` evidence navigation/proposals, Checkpoint branch/fork controls, and Quartermaster `q` / `/mnt/llm` governance surfaces over owner contracts.
- [ ] 3.2 Execute native macOS window acceptance (keyboard/IME/focus/accessibility, narrow layout, long evidence streams, and standalone bundle verification) before packaging `Alan.app`.
