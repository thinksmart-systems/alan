# Tasks: Polish Alan OS Desktop UX

## PR 1: OpenSpec & P0 Interaction Bleeding-Stop

- [x] 1.1 Create `openspec/changes/polish-alan-os-desktop-ux/` (`proposal.md`, `tasks.md`, `specs/alan-os-desktop-ux/spec.md`) and validate with `just openspec-check`.
- [x] 1.2 Remove global `Tab` hijack for mount RO/RW toggling in `canvas.rs`; keep explicit mount-chip badge click toggling.
- [x] 1.3 Register `/` and `@` composer popovers on `AgentLayerStack` so `Esc` dismisses open popovers without interrupting running agents.
- [x] 1.4 Fix Command Palette and Mount Picker keyboard highlight tracking (`ArrowUp`/`ArrowDown`/`Home`/`End`) so `Enter` executes the highlighted item rather than hardcoded index `0`.
- [x] 1.5 Add `Enter` / `⌘Enter` submission on Blank (`desktop/blank.rs`) and Delegation (`desktop/delegation.rs`) views.
- [x] 1.6 Persist `default_mode` in `GuiPrefs` (`prefs.rs`, `lib.rs`, `state.rs`, `settings/general.rs`).
- [x] 1.7 Render optimistic user message bubbles on submit in `canvas.rs` (eliminating the blank gap before server echo) and move `@` / Mount Picker directory scanning off the UI thread.
- [x] 1.8 Add explicit `disabled` and `loading` button states, upgrade primary/icon hit targets to `28–32px`, and widen destructive/safe button separation (`>=12px`) in `components.rs` and action bars.
- [x] 1.9 Add a unified secondary confirmation modal (`DialogParts`) for destructive actions (unbind project, uninstall MCP/Skill, close Blank view with unsent draft, rollback checkpoint — removing duplicate rollback buttons) and direct GUI `✕` cancel buttons for queued prompts (plus `/discard`).
- [x] 1.10 Run `cargo fmt --all -- --check`, `cargo test`, `cargo clippy --all-targets -- -D warnings`, `./scripts/check-rust-source-size.sh`, and `just openspec-check`.

## PR 2: P1 OS Spatial Shell & Input-First Slash Commands

- [x] 2.1 Remove the ghost sidebar (`rail.rs` drawer hidden behind Logo) and dead `/ <project>` breadcrumb from the System Bar; make `[a9] Alan` open Overview and streamline `+ New`.
- [x] 2.2 Merge Tile Header into a single `38px` Acme Tag Bar (`Close` instead of `Del`, `28×28px` zoom/drag hit area, long-running heartbeat, remove `Input`/`Output` naked links) and restrict the top Yield Bar to non-focused/background projects.
- [x] 2.3 Implement adaptive Tile + Scroll layout (`niri`/`PaperWM` 1–2 fill, 3+ horizontal scroll with preferred widths), zero-tile auto starter tile, clear active vs inactive tile/composer focus contrast, and inner vs desktop scroll gesture separation.
- [x] 2.4 Render pure visual micro-wireframe thumbnails in the bottom Dock (`axis`) with deterministic project hue, status dot, and off-viewport unread completion dot.
- [x] 2.5 Convert `Settings` into a first-class desktop tile rather than a full-screen takeover.
- [x] 2.6 Expand Composer Slash Commands to the unified 4-group system (Core / Workspace / Memory & Extensions / dynamic Skills) using `AutocompleteParts` with in-place two-stage pickers (`/model`, `/posture`, `/project`, `/resume`, `/memory`).

## PR 3: P2 Swiss Plan 9 Visual Unity & Progressive Disclosure

- [ ] 3.1 Unify `0–2px` sharp Swiss corners across all `apps/alan-gui` views (`R_SM = 0`, `R_MD = 2`).
- [ ] 3.2 Move secondary jargon (`#pid`, `CoW · git`, `aP`, `Admission unconfirmed`, `BM25 + CJK`) out of primary chrome into progressive disclosure details/tooltips.
- [ ] 3.3 Make Starter Prompts prefill and focus Composer instead of blind auto-submit.
- [ ] 3.4 Add sort arrows (`▲`/`▼`) and hover affordances to Activity Overview table headers.
- [ ] 3.5 Make theme tokens reactive (eliminating full-tree `each` remount on Light/Dark switch) and stabilize `each` keys in `inspector.rs` Usage tab and `canvas.rs` Handoff Receipt.
