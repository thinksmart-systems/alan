## ADDED Requirements

### Requirement: Pointing resolves rendered results to object identity and provenance

Alan SHALL resolve pointed or selected results on the shared rendering path to
provider-owned object identity, binding scope, and evaluation provenance without
per-Tile buttons or domain branches, reporting missing or ambiguous evidence
explicitly.

#### Scenario: Point at a bound evaluation result

- **WHEN** the user points at or selects a rendered item backed by a completed evaluation
- **THEN** Alan resolves its stable `ObjectIdentity` and `ProvenanceRecord` on the shared path
- **AND** contextual actions and disabled reasons derive from the effective binding

#### Scenario: Evidence is incomplete or ambiguous

- **WHEN** a pointed region has no recorded identity, aggregates multiple sources, or targets a hidden item
- **THEN** Alan reports `insufficient_evidence`, `multi_source`, `ambiguous`, or `hidden_or_removed`
- **AND** Alan never guesses a control identity, clicks through an opaque surface, or retargets another row

### Requirement: Adopting a verified change governs subsequent real invocations

Alan SHALL let a user adopt a verified change via `Follow`, `Pin`, `Fork`, or `Undo`
across at least two real consumers with independent live inputs, persisting across
restart, previewing affected sites, and re-enforcing target project grants. Stale
snapshots, `generation` mismatches, and `Outcome::Unknown` SHALL block adoption or
replay; `Undo` SHALL change future bindings only without altering history or
repeating external effects.

#### Scenario: Adopted binding recomputes on live data after restart

- **WHEN** the user reviews `affected_sites()`, adopts a change, restarts Alan, and opens new live data
- **THEN** the adopted consumer recomputes using the saved revision on the fresh data
- **AND** pinned sites and historical observations remain intact

#### Scenario: Stale snapshot, generation mismatch, or unknown external outcome blocks adoption

- **WHEN** input data changed since comparison, another writer advanced `Book` `generation`, or an action has `Outcome::Unknown`
- **THEN** Alan rejects adoption or replay and preserves the prior binding until re-verified or reconciled
- **AND** `Undo` restores only the prior binding for future runs without rewriting history or repeating external effects

#### Scenario: Cross-project reuse enforces target grants without inheritance

- **WHEN** a command from Project A runs in Project B or after Project B's grant is revoked
- **THEN** Alan feeds Project B's authorized inputs and re-checks Project B's grants
- **AND** missing or revoked grants fail closed without accessing Project A

#### Scenario: Frozen observation stays separate from non-pure live execution

- **WHEN** a candidate is compared against an `Observed` evaluation (namespace reads, `alan.llm.decide`, `alan.mcp.callReadOnly`, or `alan.propose`)
- **THEN** comparison replays deterministically on frozen inputs and recorded receipts
- **AND** Alan never silently re-runs namespace reads, model decisions, MCP calls, or proposals without explicit user choice

### Requirement: Agent co-programs in place while humans retain adoption authority

Alan SHALL let an Agent inspect pointed provenance, edit ordinary TS, TSX, or typed
Rust, run comparisons and batch counterexamples over shared interfaces, and surface
diffs in place without JSON shuttling, chat copying, or external coding agents. Only
the human SHALL adopt or widen grants.

#### Scenario: Agent proposes a verified edit from a pointed result

- **WHEN** the user points at a result and asks Alan to change the producing program
- **THEN** the Agent uses shared inspection, evaluation, and proposal interfaces to check counterexamples and surface the diff and affected sites in place
- **AND** no manual JSON shuttling, chat program copying, or external coding agent is required

#### Scenario: Agent cannot self-adopt

- **WHEN** an Agent completes a proposal or invokes a semantic control while an Agent action is active
- **THEN** Alan blocks adoption and requires an explicit human decision bound to the reviewed revision and generation

### Requirement: Recursive self-modification preserves independent verification and rollback

Phase 7 qualification SHALL pass frozen-host unseen domains and interactions plus
recursive modification of Alan's version-comparison tool while keeping ground-truth
observations, independent checks, and offline rollback outside the modified tool.

#### Scenario: Alan improves its comparison tool and applies it to the next change

- **WHEN** Alan modifies the version-comparison tool, the user adopts it, and Alan uses it on a subsequent real change
- **THEN** the next comparison runs with zero new host domain branches
- **AND** ground-truth observations, independent checks, and offline rollback remain intact if the tool fails
