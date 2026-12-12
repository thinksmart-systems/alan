## 1. Recoverable handoff

- [x] 1.1 Preserve changed content and base identities independently of the live Host.
- [x] 1.2 Protect failed delivery through exit and orphan GC, and report errors.
- [x] 1.3 Verify binary, large, deleted and linked paths, concurrent edits and failure retention.

## 2. Pinned inputs

- [ ] 2.1 Fork nested workspaces from the physical parent with a distinct Host destination.
- [ ] 2.2 Pin one input across arena candidates and clean it on all exits.
- [ ] 2.3 Verify dirty inputs, fallback, parent isolation and contender equality under Host changes.

## 3. Guarded publication

- [ ] 3.1 Stage changes, coordinate writers, recheck expected identities and persist sync intent.
- [ ] 3.2 Inspect interrupted delivery without replay and expose bounded, path-safe branch status.
- [ ] 3.3 Test conflicts, interruption between writes, restart, diagnosis and clean completion.

## 4. Delivery

- [ ] 4.1 Pass strict OpenSpec validation and applicable local verification for each slice.
- [ ] 4.2 Complete CI, current-head Codex review, thread resolution and squash merges.
- [ ] 4.3 Sync merged requirements into canonical specs and archive after implementation lands.
