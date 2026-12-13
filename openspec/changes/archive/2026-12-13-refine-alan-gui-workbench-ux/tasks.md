# Tasks

> **ADR-0068 scope** · This change owns work presentation, evidence and scoped input.
> The original workbench milestones below record earlier designs. The current delta
> supersedes conflicting layout, version and execution assumptions. Checked tasks
> alone do not establish delivery. See the [verification record](verification.md).

## 1. Root-First Zero-Wake Lifecycle & State Model (`apps/alan-gui/`)

- [x] 1.1 Remove `sleeping` and `Wake` states, labels, avatar moods, and palette actions across `state.rs`, `rail.rs`, `canvas.rs`, `inspector.rs`, `avatar.rs`, and `palette.rs`; unify unlaunched and quiescent app-hosted projects under `idle`, and display the `tty` badge strictly for externally owned terminal instances. Verify with `cargo test --offline --locked` in `apps/alan-gui/` asserting zero `sleeping` UI strings and distinct `idle` vs `tty` projection states.
- [x] 1.2 Implement Root-First landing and transparent lazy boot (`idle → starting... → running`) on first submission in `state.rs`, `canvas.rs`, and `host_runner.rs`, rendering last rollout/handoff brief, unread Cron Inbox summary, and a live focused Composer immediately upon project selection. Verify with unit tests covering queued submission replay across lazy boot and no-op landing without booting.
- [x] 1.3 Add the `Scratchpad (--ephemeral)` launcher at the trailing end of the Project Rack (`rail.rs`, `host_runner.rs`) isolated from persistent project Ledgers, and verify via `host_runner` unit tests that `--ephemeral` is passed and no project Ledger mutation occurs.

## 2. Single-Source Layout Foundations, Global Yield Bar & Editions (`apps/alan-gui/`)

- [x] 2.1 Establish the initial `PROJECT RACK` state and projection contracts (`rail.rs`, `state.rs`) showing calm status LEDs (`idle`, `running`, orange `yield`), quiet Cron Inbox unread counts, `tty` badges, and deterministic geometric/pixel-beacon `Avatars` (zero human names or `@mention` chat), later upgraded to the dual-orientation `Top | Side` split-drawer bay in Section 7. Verify with projection unit tests covering multi-project unread counts and status signals.
- [x] 2.2 Implement the global `36px` blocking `Needs You` Yield bar above Stage (`lib.rs`, `state.rs`, `canvas.rs`) with cross-project `[1/N]` cycling, `⌘J` triage, inline `Approve`/`Deny`, expandable inline `Inspect`, and `Jump ↗`, while keeping passive Cron Inbox digests non-blocking in the Project Rack and Inspector. Verify with state-machine unit tests for `[1/N]` wrap-around, cross-project jump focus, and Inbox non-blocking separation.
- [x] 2.3 Trim the Right Inspector (`inspector.rs`, `state.rs`) to collapsed-by-default (`⌘\`, topbar telemetry capsule toggle, wide-screen pin) with strictly 2 tabs (`Mounts & Inbox` | `Files` with `Mount in Finder` via `alan ns reify`), removing the redundant `/proc` tab. Verify with unit tests confirming `DrawerTab` exposes only the 2 tabs and default collapsed state.
- [x] 2.4 Verify isomorphic layout, contrast, and semantic parity across `Field` (`Field Silver` / `Field Black`) and `Swiss` (`Light` / `Dark`) editions in `components.rs`, adding snapshot/token unit tests covering all four edition-theme combinations.

## 3. Center Stage Header, `Chat | Tape | Changes` & Handoff Receipts

- [x] 3.1 Build the Center Stage Header (`canvas.rs`, `state.rs`) with clickable focus breadcrumb (`project / Root ▸ #42 · CoW` returning to Root in 1 click) and `Chat | Tape` (`⌘T`), with Workstream listing/creation consolidated into the Section 7 split-drawer recessed bay. Verify with unit tests for breadcrumb reset.
- [x] 3.2 Upgrade `Chat` and `Tape` (`canvas.rs`, `tape_view.rs`) to display clean narrative, collapsed read-only `Action Summary` disclosures, Inline Live Process Receipt Cards (1-click dive into `/agent/<pid>`), structured Handoff Receipt Cards (1-line verdict, honest Proof Chips, topology-agnostic Delivery Anchor, tabular Machine Telemetry strip with elapsed/tokens/cache/cost/turns/tools/isolation backing/expandable commands, and quiet `Diff`/`Rollback`/`Open ↗`), and per-Checkpoint click-to-rollback without a `Graph` view (Checkpoint Fork explicitly deferred pending runtime `machine/ctl` fork support). Verify with unit tests covering honest Proof Chip provenance and Checkpoint rollback intent dispatch.
- [x] 3.3 Implement full-width `Changes` (`Diff` / `⌘D`, `Esc` returning to `Chat`) on Stage and wire discreet external handoff (`Terminal ↗` running `alan attach --runtime-dir <dir> --agent <path>` for the active `/agent/<pid>`, `Editor / Finder ↗`, and `⌘K` palette updates). Verify with unit tests validating `StageTab` transitions (`Chat` ↔ `Changes` via `⌘D`/`Esc`) and exact `alan attach` command arguments.

## 4. Mechanism-First Isolation (`CoW`) & Topology-Adaptive Delivery

- [x] 4.1 Replace Git-centric `Worktree` UI labels and manual `Apply Back` controls (`canvas.rs`, `cli_bridge.rs`, `model.rs`) with `Read-Only`, `Shared`, and `Isolated (CoW)`, backed by native APFS `clonefile(2)` (macOS) / `FICLONE` (Linux) with deterministic fallback to `git worktree` only when CoW is unavailable, surfacing the actual resolved backing in Machine Telemetry. Verify with unit and integration tests covering CoW selection, deterministic fallback, and telemetry reporting.
- [x] 4.2 Reconcile topology-specific receipts with explicit sync, evidence, interruption and recovery in the current delta.

## 5. Keyboard-First Composer & Zero-Confirmation Host Mount Chips

- [x] 5.1 Implement Idle vs. Running Composer state and keyboard bindings (`canvas.rs`, `state.rs`): Idle (`Enter` sends, `!` lights `CMD` badge, `@` picks project files/context, `/` opens slash commands) and Running (`Enter` queues, `⌘Enter`/`Steer` steers mid-flight, tactile `Stop (Esc)` interrupts). Verify with unit tests covering input routing, `CMD` mode detection, queue vs. steer intents, and `Esc` cancellation.
- [x] 5.2 Implement `⌘⇧M` (`mod+shift+m`) / `/mount` fuzzy picker and folder drag-and-drop (`canvas.rs`, `state.rs`, `host_runner.rs`) creating `RO`-default Mount Chips above the Composer (`click`/`Tab` toggles `RO` ↔ `RW`) with zero secondary confirmation modal, forwarding approved grants through Host Mount Service without exposing raw Host paths in AgentFS JSON. Verify with unit tests covering Mount Chip creation, `RO`/`RW` toggling, and Host path omission.

## 6. Micro-Skeuomorphic Project Rack (`Top | Side`) & Split-Drawer Recessed Bay

- [x] 6.1 Implement dual-orientation Rack state, CLI flags, topbar controls, shortcuts, and Stage Header cleanup (`state.rs`, `main.rs`, `lib.rs`, `palette.rs`, `canvas.rs`):
  - Add `RackLayout` (`Top` default Form 3, `Side` Form 4), `rack_bay_open`, `rack_bay_pinned`, `select_project_from_rack`, `focus_agent_from_bay`, `--rack top|side`, `--rack-bay open|closed`, `⌘E` bay toggle, and `⌘K` palette commands (`Switch Rack Layout: Top / Side`, `Toggle Project Bay (⌘E)`).
  - Refine Topbar right to discreet `⌘K`, `Mounts · N`, `Files`, `Top | Side`, `Field | Swiss`, `Light | Dark`, and `⚙` (`Settings ⌘,`)—keeping `Sound` inside `Settings > General & Sound` and `⌘K`.
  - Retire the duplicate Stage Header collapsible Workstreams strip & inline creation form cleanly, keeping only a quiet `Bay · N WS (⌘E)` trigger alongside the clickable focus breadcrumb, optional `tty` badge, and `Chat | Tape`.
  - Verify with `state.rs` unit tests for `RackLayout`, trigger cadence, and `Pin` auto-close behavior.
- [x] 6.2 Implement GPU `Painter` hardware primitives and the `Top` (Form 3) + `Side` (Form 4) Project Rack & Split-Drawer Recessed Bay (`hardware.rs`, `rail.rs`):
  - Add `rack_screw`, `rack_notch_up` (`▲`), `rack_notch_left` (`◀`), `bay_perforated_backdrop`, and `rack_led` primitives in `hardware.rs`.
  - Build `render_top_rack` / `render_top_bay` (`~175px` min blade width, horizontal scroll beyond 5–6 projects, `~220px` multi-row cartridge grid 4–5 per row capped at `~230px` height with vertical scroll) and `render_side_rack` / `render_side_bay` (fixed vertical 1U blades with zero vertical slot jump, full-height vertical recessed `BAY` scrolling cleanly for 10–20 Workstreams, floating/auto-closing on `<1100px` viewports unless pinned).
  - Enforce trigger cadence (unselected blade -> `Root` with bay closed; active blade / `N WS ▾` / `Bay · N WS (⌘E)` / `⌘E` -> split bay; cartridge click -> activate + auto-close unless `Pin` is enabled), dynamic `tty` visibility (zero empty footprint), trailing `Scratchpad (--ephemeral)` + `+` bind module, and inline `+ New Workstream` creation at the bay bottom inserting a cartridge immediately without modal dialogs.
  - Enforce material distinction (`Field`: CNC anodized 1U blades, top specular chamfer, subtle rail CNC fastener marks, dark micro-perforated backplate with inner top shadow, machined `▲`/`◀` notch, recessed optical micro-LEDs; `Swiss`: 100% isomorphic split-drawer structure and `▲`/`◀` notch using crisp matte architectural planes, 1px hairlines, and Klein Blue/high-contrast accents with zero screws or perforation dots).
- [x] 6.3 Run full post-Rack verification gates (`cargo fmt --check`, `cargo check --offline --locked`, `cargo test --offline --locked`, `cargo clippy --offline --all-targets -- -D warnings`, `CARGO_NET_OFFLINE=true nsh check`, `openspec validate --changes --strict`, `./scripts/check-openspec-current-surfaces.sh`, `./scripts/check-rust-source-size.sh`, `./scripts/check-rust-architecture.sh`, `./scripts/check-host-source-boundaries.sh`) and perform native macOS visual screenshot QA across `Top` (`closed` and `open` bay) and `Side` (`closed` and `open` bay) in `Field Silver`, `Field Black`, `Swiss Light`, and `Swiss Dark`, verifying notch alignment, zero topbar overflow at `1280px`, `<1100px` `Side` bay behavior, and retired Stage Header strip.

## 7. End-to-End Verification, Documentation & Archive Readiness

- [x] 7.1 Complete initial Root-First, Yield bar, `Chat | Tape | Changes`, `Isolated (CoW)`, and Composer verification gates and native macOS screenshot QA across all four edition-theme combinations (pre-Rack foundation pass).
- [x] 7.2 Update `apps/alan-gui/README.md` shortcut/UX documentation (`Top | Side` Rack + Split-Drawer Bay, `⌘E`, `⌘⇧M`, `⌘D`, `⌘T`, `⌘\`, `⌘J`, `⌘K`, `⌘,`, Root-First & `Isolated (CoW)` summary), complete PR review + CI checks, and merge.


## ADR-0068 reconciliation

See [verification](verification.md) for the exercised paths, fixtures and limits.

- [x] 8.1 Implement the remaining work presentation, evidence and scoped input delta against the continuous desktop.
- [x] 8.2 Verify an idle Root with a busy child, command provenance after recovery and conflicting candidates with disjoint checks.
- [x] 8.3 Verify CI and review on the final commit. After implementation merges, sync only verified requirements and archive.
