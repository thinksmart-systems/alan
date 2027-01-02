## ADDED Requirements

### Requirement: Shared pointing and semantic controls expose domain-agnostic provenance

`Alan.app` SHALL project read-only `ObjectIdentity` and `ProvenanceRecord` metadata
through the shared `surface.rs` / `desktop/point/` path and `nsh-ui-sdk` semantic
controls without domain branches or weakening Channel A / Channel B isolation.

#### Scenario: Semantic inspection respects caller channel authority

- **WHEN** a user or allowlisted semantic caller inspects a pointed result with recorded provenance
- **THEN** `Alan.app` exposes only authorized identity, provenance status, and effective actions with disabled reasons
- **AND** Channel B (`viewport.sock`) remains presentation-only and never exposes adoption or grant controls

### Requirement: Confined local TSX views hot-replace without losing host-owned state

`Alan.app` SHALL host local-only live TSX views over upstream `nsh-nshs`
(`App::replace`) with empty `Access`, a fail-closed host interface, off-thread
compilation, revision-fenced handlers, and host-owned work state, keeping distributed
`.nshpkg` Live Apps paused.

#### Scenario: Live TSX replacement preserves selection and resets component-local state

- **WHEN** an Agent or user edits a live TSX view and adds or changes an event handler
- **THEN** `Alan.app` compiles off the UI thread, swaps via `App::replace`, keeps host-owned selection and provenance, and drops superseded handlers
- **AND** component-local state resets explicitly while the new handler runs on the current revision

#### Scenario: Faulty TSX candidate or revoked grant recovers cleanly

- **WHEN** a candidate fails to compile, traps, exceeds budget, or loses an active grant
- **THEN** `Alan.app` retains or restores the last confirmed view or native Rust fallback without losing selection, evidence, or unsent drafts
