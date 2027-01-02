# Phase 7 Architecture · Programmable Alan

Extends [ADR-0077](../../../docs/adr/0077-self-hosting-personal-computing.md) and closes
the limits recorded in [Phase 6.5](../archive/2027-01-02-edit-live-evaluations/results.md).
Preserves `just arch`, zero-DSL discipline, the Two-Caller Rule, and existing `aP` / Host
Mount grant authority.

```text
pointed result (surface.rs + desktop/point/ + nsh-ui-sdk)
  -> ObjectIdentity + ProvenanceRecord | insufficient_evidence | ambiguous
  -> Agent check_command (inspect / evaluate / propose + counterexamples)
  -> in-place diff + Library::affected_sites() -> human-only adoption
  -> Library::Link { Follow | Pin | Fork | Command } -> atomic Book
  -> >=2 real live call sites + optional P1 confined nsh-nshs TSX view
```

## 1. P0.1 · Shared Object Identity & Provenance

`apps/alan-gui/src/desktop/surface.rs` already wraps every Tile in `point::quote::area`
and workspace+dock in `point::region::desktop`; `desktop/point.rs` projects frozen strip
geometry via `nsh_ui_sdk::inspection::inspect_strip`. Reuse that single path instead of
per-Tile Explain/Inspect buttons or domain `match` branches:

- **Model (`apps/alan-gui/src/model/evaluation.rs`, `client/actions.rs`)**:
  Add `ObjectIdentity { owner_scope, stable_item_key, source_kind }` (provider-owned
  keys only—never row indices, coordinates, tile numbers, or display text),
  `ProvenanceRecord { identity, evaluation, binding_site, revision, input_digest,
  effect_class }`, and explicit fail-closed `ProvenanceResolution` (`Resolved` |
  `MultiSource` | `InsufficientEvidence` | `Ambiguous` | `HiddenOrRemoved`).
- **Shared pointing & bindings (`desktop/{surface.rs, point.rs, point/{region,quote,history}.rs}`,
  `palette/bindings.rs`, `agent_bridge.rs`)**:
  Surfaces register optional read-only provenance records during ordinary rendering.
  Pointing queries the frozen frame table via `nsh-ui-sdk` `inspect_strip` (opaque
  regions stay opaque per NSH #8885; never click through) and maps `Subject::Item(i)` to
  Alan's provenance table strictly inside Alan—zero new `nsh-ui-sdk` Rust APIs or
  `nsh-agent/0.3` wire fields (reuse `AgentScope::row`, `ComponentDescriptor::state_fn`,
  `LiveAgentBridge`, `host_approval_confirm_policy()`, `is_agent_action_in_progress()`,
  and `ShortcutRegistry` out-of-the-box). `palette/bindings.rs` and `agent_bridge.rs`
  derive contextual actions and disabled reasons from resolved provenance and caller
  channel grants.

## 2. P0.2 · Live Adoption & Frozen-vs-Live Separation

- **Generalized `Library::Link` & `Book` (`apps/alan-gui/src/method.rs`, `method/uses.rs`, `order/book.rs`)**: Add `Fork { site_scope, origin_revision, origin_name, program }` alongside `Follow`, `Pin`, and `Command`, keyed by explicit `SiteScope` (`Device` | `Project(key)` | `ExplicitInput`). Add `Library::affected_sites(&candidate)` to preview every impacted consumer before confirmation. Keep Host Mount paths and grants out of `Library`/`Book`.
- **Real live call sites (`order/{personal.rs, compose.rs}`, `personal/{live.rs, live/keep.rs, commands.rs, builtins.rs}`)**: Replace dialog-local `"Use here"` and manual-JSON-only `"Save a copy"` with atomic `Book` adoption (`CAS generation` + `WriteLock` + example verification on reload) wired into `>=2` live consumers fed by independent live inputs (Monitor, Quick Open, `desktop/*` built-ins, named live commands). Stale input snapshots, concurrent `generation` mismatches, and `Outcome::Unknown` external outcomes block live adoption or replay; `Undo` updates future selection only without altering history or repeating effects. Re-check target project grants on every cross-project invocation (revoked or missing grants fail closed with zero inheritance).
- **Composable Frozen-vs-Live Separation (including PR #1858 `579dbe027`)**: Tag every `Evaluation` with lossless `EffectClass` (`Pure` | `Observed { namespace_reads, budgeted_decisions, read_only_mcp, proposals }`), retaining frozen input digests and all applicable receipts (`decisions_used`, model, MCP server/tool, `third_party_mcp` taint, proposal metadata) without dropping fields when one run combines `alan.llm.decide`, `alan.mcp.callReadOnly`, `alan.ns.*`, or `alan.propose`. Only `Pure` allows direct pure offline replay; any `Observed` run replays comparison strictly on frozen observations and **never** silently re-executes namespace reads, model decisions, MCP calls, or proposals. Live re-execution requires explicit user trigger under active grants and `ConnectionLimits::max_decisions` and records a new `Evaluation`.

## 3. P0.3 · Agent as Co-Programmer

- **Sanitized Rust diagnostics (`method/{program.rs, requests.rs, rust/{compiler.rs, typed.rs.in}}`)**:
  Strip Host paths/temp dirs from `rustc` stderr while retaining guest line, column,
  error code, and explicit `fn apply` mismatch guidance so Agents self-correct without
  human entry-name rescue hints.
- **Shared `check_command` surface (`crates/tools/src/check_command.rs`)**:
  Expose `inspect`, `evaluate`, and `propose` (plus batch counterexamples) backed by
  `method/requests.rs`. Require `is_project_grant(cwd)` only for `{file: ...}` hydration;
  allow pure inline/pointed checks without a project grant.
- **In-place review (`personal/request.rs`, `canvas/message.rs`, `tape_view/receipts.rs`,
  `agent_bridge.rs`)**:
  Render `propose` diffs, counterexamples, and `affected_sites()` impact directly at the
  pointed site (zero JSON shuttling, chat copying, command hunting, or external coding
  agent). Enforce `!nsh_ui_sdk::is_agent_action_in_progress()` plus exact `if_revision`
  and `generation` checks on every human adoption/undo control.

## 4. P1 · Productized Native Live UI (`NSH` + `nsh-nshs` + `nsh-ui-sdk`)

- **Lockstep alignment (two steps)**: `longbridge/nsh v0.12.0` does not ship `nsh-nshs`. Step A bumps `apps/alan-gui` to crates.io `nsh-{core,base,platform-*} =0.12.0` (`default-features = false`) + `nsh-ui-sdk v0.21.0+` (`1f98849` + `NSHS2001` readonly-array fix across `selection.ts`/`store.ts`). Step B pins verified post-`0.12.0` upstream NSH mainline (`b37923a`, or next release shipping `nsh-nshs` `hot::Builder` + `App::replace`, zero QuickJS fallback), aligns `nshs` across `alan-gui` and `crates/tools` (`method/typescript/guard.rs`), sets `[profile.dev.package.nsh-nshs] opt-level = 2`, and passes `just deny` / offline lock checks.
- **Confined host (`apps/alan-gui/src/live_ui/`)**: Dedicated `nsh_nshs::App` with empty `Access { declared: Capabilities::default(), granted: Some(Capabilities::default()) }` (never `Access::default()`), deny-all `HostBridge` (no ambient FS/network/process/disk imports), and explicit resource budgets.
- **State, handler & fault isolation**: Work-owned state (selected `ObjectIdentity`, provenance, input digest, focus/scroll anchor, unsent drafts) stays in Alan `Store`/`Book` and pushes via `host_event`; component-local state resets explicitly on `App::replace` or recovery. `hot::Builder::build` runs off the UI thread (pure diffs show immediately); superseded event handlers/timers are never reused and late events drop via `(view_id, revision_epoch)`. Compile failure keeps the active view; traps, panics, budget exhaustion, or grant revocation restore the last confirmed view or native Rust fallback immediately.
- **Agent-authored TSX & latency budgets**: Agents author/edit ordinary TSX importing `nsh-ui-sdk` behaviors, checked via `nsh check` / `nsh test --nshs` and host event checks. Report cold build, warm replace, pure compare, and interaction timings separately (median & p95 on pinned hardware; targets: pure compare `<500ms`, off-thread warm TSX replace `<1,500ms`, mounted event `<16ms`). Distributed `.nshpkg` Live Apps (`add-nsh-live-apps-runtime`) remain paused.

## 5. Strict Anti-DSL & Two-Caller Rules

- **Anti-DSL**: Ordinary TS, TSX, and typed Rust only. Zero `{if, then}` or `{onClick,
  run}` JSON, widget-tree JSON, field-name UI heuristics, per-Tile Explain/Inspect
  buttons, or host domain `match` branches. Metadata holds only identities, scopes,
  revisions, and evidence.
- **Two-Caller Rule** (single-caller helpers stay inline with their owner):

| Abstraction | Owner | Production Callers (`>=2`) |
| --- | --- | --- |
| `ObjectIdentity` & `ProvenanceRecord` | `model/evaluation.rs` | (1) `desktop/surface.rs` + `desktop/point/`; (2) `tape_view/receipts.rs` + `personal/request.rs`; (3) `agent_bridge.rs` |
| `EffectClass` (`Pure \| Observed { .. }`) | `model/evaluation.rs` | (1) `client/actions.rs`; (2) `personal/live.rs` + `personal/request.rs` |
| `Library::Link` (`Follow\|Pin\|Fork\|Command`) + `affected_sites()` | `method/uses.rs` | (1) `order/compose.rs` + `order/personal.rs`; (2) `personal/{commands,builtins,live}.rs` |
| Sanitized Rust diagnostics & `check_command` ops | `method/requests.rs` | (1) `crates/tools/src/check_command.rs`; (2) `apps/alan-gui/src/main.rs` + `personal/request.rs` |
| Confined Live TSX Host | `apps/alan-gui/src/live_ui/` | (1) Pointed in-place preview (`desktop/surface.rs`, keeping `<=1,000` LOC cap from 929 LOC); (2) Self-modifiable comparison view (`desktop/records/comparison.rs`) |

## 6. Blind Eval Protocol & Recursive Self-Modification

Freeze host SHA before drawing unseen tasks; keep withheld domains/inputs/expected
outputs outside author grants. Audit every trial diff: only domain TS/TSX/Rust, examples,
and bindings may change (any host domain branch, manual JSON shuttle, rescue hint, or
external coding agent fails the run). Report pilot, regression, and blind cohorts and
`Operated runtime:` separately.

1. **Build comparison**: retries, duplicate names, missing tests, late updates; counterexample edit preserves selection/evidence.
2. **Project notes**: group new unresolved items by origin; click back via `ObjectIdentity` provenance.
3. **Frozen-host unseen domain**: brand-new domain after host SHA freeze with zero host source edits.
4. **Unseen interaction**: Agent adds a new live TSX event handler while selection survives replace and undo works.
5. **Continuous use + restart**: adopt binding, restart Alan, feed fresh data; recomputes live while pins/history stay intact.
6. **Cross-project grant isolation**: reuse Project A command in Project B with Project B inputs; zero grant inheritance; revoke fails closed.
7. **Recursive self-modification**: Alan modifies the version-comparison tool itself (e.g. group by blast radius), adopts it, and uses it on the next real change while ground-truth observations, independent verifier, and offline rollback remain outside the modified tool.
8. **Fault recovery**: compile error, runtime trap/crash, hidden/removed/ambiguous selection, stale generation, revoked grant, `Outcome::Unknown`.
