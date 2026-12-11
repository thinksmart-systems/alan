# Tasks

## 1. Specification

- [x] 1.1 Write proposal, design and spec delta for `polish-alan-gui-pro-workbench`.
- [x] 1.2 Amend `refine-alan-gui-workbench-ux` and `integrate-alan-gui-nsh-ui-sdk` deltas to point
  superseded Rack / Bay / edition / hardware-parity requirements at this change.

## 2. Design system

- [ ] 2.1 Replace `components.rs` tokens: type scale, spacing, radii, single accent, status
  colors, elevation; remove `StyleEdition`, edition branches and hardware shadows.
- [ ] 2.2 Add `ThemeMode::System` resolved through `nsh_core::dark()`; wire Settings, palette,
  `⌘⇧L` and preferences.
- [ ] 2.3 Delete `hardware.rs` and `desk.rs`; strip sound and haptics from `tactile.rs`.
- [ ] 2.4 Replace avatars with quiet geometric marks.

## 3. Correctness

- [ ] 3.1 Single status vocabulary across topbar, sidebar, Activity, stage.
- [ ] 3.2 Remove duplicate stage header and duplicate project names.
- [ ] 3.3 Suppress Handoff Receipts for sessions without user messages.

## 4. Layout

- [ ] 4.1 Rewrite `rail.rs` as one source-list sidebar with inline agent list; remove Top rack,
  Bay, Pin, notches and `RackLayout`.
- [ ] 4.2 Rebuild topbar (breadcrumb, status chip, stage tabs, Inspector, `⌘K`).
- [ ] 4.3 Restructure Inspector into `Context` / `Usage` / `Files`.
- [ ] 4.4 Rework Settings (General first; Appearance / New projects / Command line).

## 5. Professional capabilities

- [ ] 5.1 Activity home with cross-project table and onboarding state.
- [ ] 5.2 Composer footer: mount, posture menu, live usage readout, `kbd` hints; chips row only
  when present.
- [ ] 5.3 Update palette entries and keyboard shortcuts (`⌘E`, `⌘⇧E`, `⌘⇧L`, `⌘I`).

## 6. Control surface and docs

- [ ] 6.1 Update agent control ids, Channel B allowlist and tests for retired / renamed controls.
- [ ] 6.2 Remove `--style`, `--rack`, `--rack-bay` launch flags; update README.

## 7. Verification

- [ ] 7.1 `cargo fmt --check`, `cargo clippy --offline --all-targets -- -D warnings`,
  `cargo test --offline --locked` in `apps/alan-gui/`.
- [ ] 7.2 Unit tests for theme resolution, status mapping, Handoff suppression, Inspector tabs,
  retired controls, and the `text_size` literal guard.
- [ ] 7.3 Capture light/dark screenshots of home, project, Inspector tabs and Settings.
- [ ] 7.4 PR review; after merge sync the delta into `openspec/specs/` and archive.
