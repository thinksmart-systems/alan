# Tasks

> **ADR-0068 scope** · This change owns Host lifecycle, attachment and explicit client writes.
> The original workbench milestones below record earlier designs. The current delta
> supersedes conflicting layout, version and execution assumptions. Checked tasks
> alone do not establish delivery. See [verification](verification.md) for the merged work and its limits.

## 1. Phase 0 — OpenSpec Design & Offline `nsh 0.8.0` Static Preview (`apps/alan-gui/`)
- [x] 1.1 Read `docs/adr/0064-file-tree-native-alan-gui-direction.md`, M3 (`apps/m3-nsh/`), Slowpage (`spikes/shell/`), and installed `nsh 0.8.0 (9a8afff)` CLI templates.
- [x] 1.2 Author `openspec/changes/add-file-tree-native-alan-gui/` (`proposal.md`, `design.md`, `tasks.md`, `specs/file-tree-native-alan-gui/spec.md`) capturing ownership invariants, three-zone + `⌘K` mapping, `aP` state-bridge contract, runtime gaps, and Phase 0–3 gates.
- [x] 1.3 Scaffold standalone macOS pure-Rust `apps/alan-gui/` preview (`Cargo.toml`, `Cargo.lock`, `nsh.json`, `README.md`, `src/{main,lib,navigation,canvas,inspector,palette,projection,components}.rs`) with illustrative fixtures only, keeping root `Cargo.toml`, `Cargo.lock`, and `crates/` unmodified.
- [x] 1.4 Verify offline compilation and gates: `cargo check --offline --locked`, `cargo test --offline --locked`, `CARGO_NET_OFFLINE=true nsh check`, `openspec validate --changes --strict`, `scripts/check-openspec-current-surfaces.sh`, and root Rust source/architecture/host-boundary scripts.

## 2. Phase 1 — App-First Lifecycle, Tactile Continuity & Live `aP` Workbench
- [x] 2.1 Verify `AgentActorView::Client` bounds (writes limited to `io/input`, `machine/ctl`, `requests/<id>/response`; `/proc` read-only) and per-instance runtime-dir exposure: every foreground `alan` serves `<runtime-dir>/Alan OS/namespace.ap.sock` + `host.json`; no registry exists, so the GUI lists validated `alan-*` runtime dirs and attaches only on explicit selection.
- [x] 2.2 Implement the aP client (`client.rs`: `attach_client` handshake + boot-id check), pure projections (`model.rs`), explicit discovery (`discovery.rs`) and a worker↔UI bridge (`worker.rs`: Tokio thread, `Intent`/`Update`, events-as-hints with coalesced bounded re-reads) inside `apps/alan-gui/`, depending only on `alan-ap`, `alan-shell`, `alan-agent-protocol`.
- [x] 2.3 Implement Milestone 1: bundled `alan host serve --cwd <dir>` multi-project runner (`host_runner.rs`), Resume/Fresh + Posture sheet, macOS `keep_alive_on_close` + Quit confirmation (`⌘Q`), `tactile.rs` mechanical click sound + haptics + continuity motion (`M1–M7`), and M3-style `scripts/assemble-macos-app.sh` + `scripts/install-app.sh`.
- [x] 2.4 Verified live: GUI write path, concurrent request resolution, app-hosted project launch/stop, and terminal detach behavior. Remaining work delivered in Milestone 2 & 3 below.

## 3. Phase 2 & Phase 3 — Alan-Native Views, Settings Hub & Release Gate
- [x] 3.1 Milestone 2: `alan ns reify` Finder mount command + `Conversation | Tape | Graph` 3-way switcher, collapsible sidebar Process Tree, inline Process Receipt dive-in, and `Namespace` (`Overview | Files`) drawer.
- [x] 3.2 Milestone 3: Dedicated `Settings & Extensions` Hub (`⌘,`) with `MCP Servers`, `Connections & Routing`, `Skills`, `Memory`, and `General & Sound` backed by the bundled `alan` CLI (`q`, `connection`, `account`, `pool`, `role`, `memory --json`), plus native macOS screenshot verification across all three milestones.


## ADR-0068 reconciliation

See [verification](verification.md) for the exercised paths, fixtures and limits.

- [x] 8.1 Implement the remaining Host lifecycle, attachment and explicit client writes delta against the continuous desktop.
- [x] 8.2 Exercise hidden windows, same-PID boots, missing peers, external tty and failed Host shutdown through the native app.
- [x] 8.3 Verify CI and review on the final commit. After implementation merges, sync only verified requirements and archive.
