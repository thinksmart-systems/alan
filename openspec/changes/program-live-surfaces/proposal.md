# Phase 7 · Programmable Alan (`program-live-surfaces`)

## Why

[Phase 6.5](../archive/2027-01-02-edit-live-evaluations/results.md) proved in-place
TS/Rust comparison on a checked Action and an isolated upstream TSX swap, but left four
gaps against [ADR-0077](../../../docs/adr/0077-self-hosting-personal-computing.md):
pointing yields only geometry/text without provenance; `"Use here"` is dialog-local and
`"Save a copy"` takes manual JSON rather than driving real live invocations;
`check_command` hides `inspect`/`evaluate`/`propose`, requires a project grant, and
masks Rust compile errors (`fn apply` rescue hint); and native TSX hot replacement is
not embedded inside `Alan.app`.

## Goal & Definition of Done

**Phase 7 Goal:** *Point at any meaningful result in active use -> Alan understands it,
modifies the producing program, and subsequent work naturally benefits from the change.*

Measurable DoD:
- **P0.1 (Universal provenance):** Shared desktop rendering/pointing resolves screen
  results to `(owner_scope, stable_item_key)` and evaluation provenance—or explicitly
  reports `insufficient_evidence` / `ambiguous`—with zero per-Tile Explain/Inspect
  buttons and zero domain branches.
- **P0.2 (Live adoption):** `Follow`, `Pin`, `Fork`, and `Undo` govern subsequent real
  invocations across `>=2` live consumers with independent inputs, `affected_sites()`
  scope previews, restart persistence, pin/history integrity, cross-project grant
  re-enforcement, and frozen-vs-live separation for `#1858` `alan.llm.decide` /
  `alan.mcp.callReadOnly`.
- **P0.3 (Agent co-programmer):** Agent inspects provenance, edits ordinary TS/TSX/Rust,
  runs comparisons/counterexamples over shared interfaces, and surfaces diffs in-place—no
  JSON shuttling, chat copying, command hunting, Rust rescue hints, or external coding
  agent. Human retains adoption and grant authority.
- **P1 (Native Live UI):** Confined local-only TSX hot replacement over verified
  post-`0.12.0` upstream NSH mainline (or next release shipping `nsh-nshs`) +
  `nshs`-compatible `nsh-ui-sdk` behaviors with measured latency budgets, host-owned
  work state vs reset component-local state, handler isolation, crash/grant recovery,
  and Agent-authored live TSX views. Distributed Live Apps remain paused.
- **Blind eval & recursive self-modification:** Pass all 8 frozen-host dimensions,
  including recursive modification of the version-comparison tool itself.

## Capabilities

### Modified Capabilities

- `alan-interaction-model`: Universal pointing provenance, live adoption across real call sites, Agent co-programming without JSON shuttling or rescue hints, confined local Live TSX, and 8-dimension blind eval / recursive self-modification.
- `alan-gui-nsh-ui-sdk`: Domain-agnostic identity projection on the shared pointing and `nsh-ui-sdk` semantic surface, fail-closed human adoption, and confined TSX host rules.
- `ap-codemode`: `EffectClass` frozen-vs-live provenance for `#1858` runs, path-free sanitized Rust diagnostics, and shared `check_command` `inspect`/`evaluate`/`propose`.

## Impact

Ordinary TS/TSX/Rust only—zero new expression or widget DSLs. Distributed Live Apps ([`add-nsh-live-apps-runtime`](../add-nsh-live-apps-runtime/proposal.md)) stay paused; async replay and Quartermaster promotion stay in [`promote-codemode-methods`](../promote-codemode-methods/disposition.md). Affects `apps/alan-gui`, `crates/tools`, and upstream `nsh-ui-sdk`. See [design](design.md) and [tasks](tasks.md).
