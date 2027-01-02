# Phase 7 Tasks · Programmable Alan

Non-overlapping `<400 LOC` single-purpose PR slices with explicit file ownership. Every
slice enforces the Anti-DSL and Two-Caller rules and follows `$tm` (local gates -> Draft
PR -> CI -> Ready -> `@codex review` `no major issues` -> squash merge).

## 0. Slice 0 · Specs & Upstream SDK

- [x] 0.1 Update roadmap, cross-references, and `program-live-surfaces` OpenSpec; pass `just fast-check` and `just openspec-check`.
- [ ] 0.2 Fix `nsh-ui-sdk` `NSHS2001` readonly-array compatibility (`src/behaviors/selection.ts`, `src/kernel/store.ts`, and audited TS/TSX modules) preserving TSX/Rust parity with zero Alan-specific Rust API additions; pass `just check` and `just test-tsx`.

## 1. P0.1 · Object Identity & Provenance

- [ ] 1.1 **Slice 1 (P0.1a — Provenance & `EffectClass` Model)**: Own `apps/alan-gui/src/model/{evaluation.rs, tape.rs}`, `client/actions.rs`. Add `ObjectIdentity`, `ProvenanceRecord`, `ProvenanceResolution`, and lossless `EffectClass` (`Pure | Observed { namespace_reads, budgeted_decisions, read_only_mcp, proposals }`) + behavior tests.
- [ ] 1.2 **Slice 2 (P0.1b — Shared Pointing/Rendering Path)**: Own `apps/alan-gui/src/desktop/{surface.rs, point.rs, point/{region.rs, quote.rs, history.rs}}`, `palette/bindings.rs`. Carry domain-agnostic provenance on the shared path with explicit `insufficient_evidence`/`ambiguous` handling and zero per-Tile buttons or domain branches.

## 2. P0.2 · Live Adoption Across Real Call Sites

- [ ] 2.1 **Slice 3 (P0.2a — Generalized Binding & Persistence)**: Own `apps/alan-gui/src/method.rs`, `method/uses.rs`, `desktop/island/order/{book.rs, book/transition.rs}`. Add `Fork`, `SiteScope`, and `affected_sites()`; enforce zero grant persistence and CAS restart/undo integrity.
- [ ] 2.2 **Slice 4 (P0.2b — Live Adoption Wiring)**: Own `apps/alan-gui/src/desktop/island/order/{personal.rs, compose.rs}`, `personal/{live.rs, live/keep.rs, commands.rs, builtins.rs}`. Wire `Follow`/`Pin`/`Fork`/`Undo` across `>=2` live consumers with independent inputs, frozen-vs-live `#1858` guards, and cross-project grant re-enforcement.

## 3. P0.3 · Agent as Co-Programmer

- [ ] 3.1 **Slice 5 (P0.3a — Rust Diagnostics & `check_command`)**: Own `apps/alan-gui/src/method/{requests.rs, program.rs, rust/{compiler.rs, typed.rs.in}}`, `crates/tools/src/{check_command.rs, codemode/command.rs}`. Return sanitized path-free Rust diagnostics (`fn apply` guidance), expose `inspect`/`evaluate`/`propose` + batch counterexamples, and allow pure checks without project grant.
- [ ] 3.2 **Slice 6 (P0.3b — In-Place Proposal & Diff Review)**: Own `apps/alan-gui/src/desktop/island/order/personal/request.rs`, `canvas/message.rs`, `tape_view/receipts.rs`, `agent_bridge.rs`. Render Agent diffs/counterexamples/impact in-place under `!is_agent_action_in_progress()` human adoption gates.

## 4. P1 · Productized Native Live UI

- [ ] 4.1 **Slice 7 (P1a — NSH `0.12.0` -> Post-`0.12.0` `nsh-nshs` + `nsh-ui-sdk` + `nshs` Alignment)**: Own `apps/alan-gui/Cargo.{toml,lock}`, `crates/tools/Cargo.toml` (if `nshs` aligns), `method/typescript/guard.rs`. Upgrade Step A (`nsh-* =0.12.0` + `nsh-ui-sdk v0.21.0+`) and Step B (verified post-`0.12.0` NSH `b37923a` or release shipping `nsh-nshs`, zero QuickJS), set `opt-level = 2`, and pass `just arch` + `just deny`.
- [ ] 4.2 **Slice 8 (P1b — Confined Live TSX Host)**: Own `apps/alan-gui/src/live_ui/` plus thin wiring in `desktop/surface.rs` (keeping `<=1,000` LOC cap) and `desktop/records/comparison.rs`. Add off-thread `hot::Builder`, `App::replace`, empty `Access` + fail-closed `HostBridge`, host-owned state, revision-fenced handlers, crash/grant fallback, and Agent-authored TSX views.

## 5. Verification, Blind Eval, Review & Archive

- [ ] 5.1 Run `just fast-check`, `just openspec-check`, `just verify-fast`, `just quality`, GUI/`live_ui` tests, and refresh `alan-dev` (`just install-dev`).
- [ ] 5.2 Freeze host SHA and run the independent 8-dimension blind eval (including recursive modification of the comparison tool) via `alan-dev` dogfooding; log sanitized `project:alan-dogfood` milestones.
- [ ] 5.3 Pass CI, `@codex review` (`no major issues`, threads resolved), and squash merge per slice PR.
- [ ] 5.4 Sync delta specs into `openspec/specs/`, update roadmap with verified evidence, and archive to `openspec/changes/archive/YYYY-MM-DD-program-live-surfaces/`.
