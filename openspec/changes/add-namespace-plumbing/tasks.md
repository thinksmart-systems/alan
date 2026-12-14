> **Deferred.** See [scope and conditions](proposal.md) before taking up this work.

## 1. Implementation and verification

- [ ] 1.1 Implement independently labeled views with offset reads, pagination, tail following and disconnect states.
- [ ] 1.2 Connect raw and structured controls to the same scoped owner endpoints. Check revocation before commit.
- [ ] 1.3 Resolve descriptors, visible handler declarations and explicit rule precedence across desktop and command clients.
- [ ] 1.4 Test granted Root with Client NotFound, revoked selection, partial pages, stale offsets, ambiguous URIs and handler loops.

## 2. Delivery

- [ ] 2.1 Validate OpenSpec and quality, pass CI and resolve review on the final implementation commit.
- [ ] 2.2 After merge, sync verified deltas to canonical specs, check for remaining obligations and archive only when complete.
