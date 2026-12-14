# Proposal: Polish Alan OS Desktop UX (Swiss Plan 9 Shell, Input-First Slash Commands, and Interaction Safety Nets)

## Why

`Alan.app` (`apps/alan-gui`) has landed the core Plan 9 `rio`-style desktop surface and `nsh-ui-sdk v0.13.0` semantic bridge, but dogfooding revealed high-friction P0/P1/P2 interaction and visual gaps:
- **Interaction hazards (P0)**: Global `Tab` hijacks mount RO/RW toggling; `/` and `@` composer popovers are not registered on `AgentLayerStack`, so `Esc` interrupts running agents instead of dismissing popovers; Command Palette and Mount Picker ignore keyboard arrow highlights and always submit index `0`; Blank and Delegation views lack `Enter`/`⌘Enter` submit; `default_mode` is not persisted in `GuiPrefs`; synchronous `@`/Mount Picker filesystem scans block the UI thread; submitting a prompt leaves a blank "swallowed message" window; primary hit targets are undersized (`<28px`), destructive buttons sit too close to safe buttons without confirmation modals, and queued prompts have no direct GUI cancel button.
- **OS shell friction (P1)**: A hidden ghost sidebar (`rail.rs`) remains behind the Logo; the System Bar displays a stale `/ <project>` breadcrumb; tile headers stack two rows (`32px` + `48px`) with confusing `Del`/`Input`/`Output` affordances; Settings takes over the full window instead of opening as a standard desktop tile; the Composer only offers 5 slash commands instead of an Input-First 4-group slash system powered by `AutocompleteParts`; and multi-tile layouts / Dock thumbnails need crisp `niri`/`PaperWM` adaptive tiling and zero-text micro-wireframe thumbnails.
- **Visual & reactive polish (P2)**: Mixed `6/8/9/12px` corner radii clash with Swiss Plan 9 `0–2px` geometry; internal jargon (`#pid`, `CoW · git`, `Admission unconfirmed`, `BM25 + CJK`) leaks into primary chrome; Starter Prompts blind-submit instead of prefilling; Activity Overview table headers lack sort arrows (`▲/▼`); and theme switching remounts the full view tree.

## What Changes

Deliver the approved **Alan OS Desktop UX Polish** across three sequential PRs:
1. **PR 1 — OpenSpec + P0 Interaction Bleeding-Stop**:
   - Remove global `Tab` hijack for mount RO/RW toggling; register `/` and `@` popovers on `AgentLayerStack`; fix Command Palette and Mount Picker arrow/Home/End highlight tracking and `Enter` execution; add `Enter`/`⌘Enter` submission on Blank and Delegation views; persist `default_mode` in `GuiPrefs`; render optimistic user messages on submit; move `@` and Mount Picker directory scanning off the UI thread; add explicit `disabled` and `loading` button states, `28–32px` hit targets, and `>=12px` destructive separation; unify destructive actions behind a single confirmation modal and add direct `✕` cancel buttons for queued prompts (plus `/discard`).
2. **PR 2 — P1 OS Spatial Shell & Input-First Slash Commands**:
   - Remove the ghost sidebar and dead `/ <project>` breadcrumb; make `[a9] Alan` open Overview and streamline `+ New`; merge tile headers into a single `38px` Acme Tag Bar (`Close`, `28×28px` zoom/drag handle, long-running heartbeat, background-only Yield Bar); implement adaptive Tile + Scroll layout, zero-tile starter tile, active/inactive focus contrast, scroll gesture separation, pure visual Dock minimap thumbnails, Settings-as-a-tile, and the 4-group `AutocompleteParts` slash command system with in-place two-stage pickers.
3. **PR 3 — P2 Swiss Plan 9 Visual Unity & Progressive Disclosure**:
   - Unify `0–2px` sharp Swiss corners across all views; apply progressive disclosure to secondary jargon; make Starter Prompts prefill and focus Composer; add `▲/▼` sort arrows and hover affordances to Activity Overview headers; make theme tokens reactive without full-tree remount and stabilize `each` keys in `inspector.rs` and `canvas.rs`.

## Impact

- Affected components: `apps/alan-gui` (`src/components.rs`, `src/prefs.rs`, `src/state.rs`, `src/lib.rs`, `src/canvas.rs`, `src/palette.rs`, `src/tape_view.rs`, `src/changes_view.rs`, `src/inspector.rs`, `src/rail.rs`, `src/settings/`, `src/desktop/`).
- Preserves all ADR-0064 / ADR-0067 / ADR-0068 invariants: pure `aP`, zero companion business DB, zero ambient daemon, projection-only tile lifecycle (`Close` never stops background agents), and `nsh-ui-sdk` semantic bridge parity.
