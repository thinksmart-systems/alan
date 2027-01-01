## 1. Implementation

- [x] 1.1 Compose scoped recall with the durable Store and operator projection, including bounded reads and revocation.
- [x] 1.2 Share CLI search semantics, route RPC through the target and remove GUI scans, domain guessing and BM25/CJK fallback.

## 2. Verification

- [x] 2.1 Boot a real Host with disposable Stores and a mock provider. Compare CLI, attached RPC and the GUI aP client for equivalent scopes, CJK, English, escaping, limits, stable ties, duplicate filenames and errors.
- [x] 2.2 Exercise Root A, independent B, children with and without delegation, volatile sessions and operator domain changes. Check read-only access, paged reads, revocation and absence of backing paths.
- [x] 2.3 Assert zero document scans by clients on empty hits. Run recall quality, System 1, proposal, checkpoint and strict OpenSpec tests.

## 3. Review and archive

- [ ] 3.1 Record verified SHA, runtime, executed counts, gaps and residual risk in the delivery PR. Complete review and merge.
- [ ] 3.2 After merge, sync both deltas into canonical specs, verify them and archive this change.
