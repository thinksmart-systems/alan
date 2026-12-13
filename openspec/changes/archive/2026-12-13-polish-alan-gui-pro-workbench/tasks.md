# Tasks

> **ADR-0068 scope** · This change owns appearance, navigation and attention.
> The original workbench milestones below record earlier designs. The current delta
> supersedes conflicting layout, version and execution assumptions. Checked tasks
> alone do not establish delivery. See [verification](verification.md) for the merged work and its limits.

## 1. Specification

- [x] 1.1 Write proposal, design and spec delta for `polish-alan-gui-pro-workbench`.
- [x] 1.2 Amend `refine-alan-gui-workbench-ux` and `integrate-alan-gui-nsh-ui-sdk` deltas to point
  superseded Rack / Bay / edition / hardware-parity requirements at this change.

## 2. Design system

- [x] 2.1 Replace `components.rs` tokens: type scale, spacing, radii, single accent, status
  colors, elevation; remove `StyleEdition`, edition branches and hardware shadows.
- [x] 2.2 Add `ThemeMode::System` resolved through `nsh_core::dark()`; wire Settings, palette,
  `⌘⇧L` and preferences.
- [x] 2.3 Delete `hardware.rs` and `desk.rs`; strip sound and haptics from `tactile.rs`.
- [x] 2.4 Replace avatars with quiet geometric marks.

## 3. Correctness

- [x] 3.1 Single status vocabulary across topbar, sidebar, Activity, stage.
- [x] 3.2 Remove duplicate stage header and duplicate project names.
- [x] 3.3 Suppress Handoff Receipts for sessions without user messages.

## 4. Layout

- [x] 4.1 Rewrite `rail.rs` as one source-list sidebar with inline agent list; remove Top rack,
  Bay, Pin, notches and `RackLayout`.
- [x] 4.2 Rebuild topbar (breadcrumb, status chip, stage tabs, Inspector, `⌘K`).
- [x] 4.3 Restructure Inspector into `Context` / `Usage` / `Files`.
- [x] 4.4 Rework Settings (General first; Appearance / New projects / Command line).

## 5. Professional capabilities

- [x] 5.1 Activity home with cross-project table and onboarding state.
- [x] 5.2 Composer footer: mount, posture menu, live usage readout, `kbd` hints; chips row only
  when present.
- [x] 5.3 Update palette entries and keyboard shortcuts (`⌘E`, `⌘⇧E`, `⌘⇧L`, `⌘I`).

## 6. Control surface and docs

- [x] 6.1 Update agent control ids, Channel B allowlist and tests for retired / renamed controls.
- [x] 6.2 Remove `--style`, `--rack`, `--rack-bay` launch flags; update README.

## 7. Verification

- [x] 7.1 `cargo fmt --check`, `cargo clippy --offline --all-targets -- -D warnings`,
  `cargo test --offline --locked` in `apps/alan-gui/`.
- [x] 7.2 Unit tests for theme resolution, status mapping, Handoff suppression, Inspector tabs,
  retired controls, and the `text_size` literal guard.
- [x] 7.3 Capture light/dark screenshots of home, project, Inspector tabs and Settings.
- [x] 7.4 PR review; after merge sync the delta into `openspec/specs/` and archive.


## ADR-0068 reconciliation

See [verification](verification.md) for the exercised paths, fixtures and limits.

- [x] 8.1 Implement the remaining appearance, navigation and attention delta against the continuous desktop.
- [x] 8.2 Exercise compact navigation with no sidebar, no Namespace window and both running and inactive work.
- [x] 8.3 Verify CI and review on the final commit. After implementation merges, sync only verified requirements and archive.
