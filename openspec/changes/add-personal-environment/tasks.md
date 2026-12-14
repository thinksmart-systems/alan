> **Deferred.** See [scope and conditions](proposal.md) before taking up this work.

## 1. Implementation and verification

- [ ] 1.1 Implement atomic restore with corrupt, missing, revoked and offline targets. Keep private context out of preferences.
- [ ] 1.2 Wire launcher, macOS status item, Dock reopen and opt-in selection capture to one explicit command path.
- [ ] 1.3 Implement bounded exchanges and event subscriptions using owner receipts, deduplication and cancellation.
- [ ] 1.4 Verify two projects with equal PIDs, denied return scope, duplicate wake, hidden approval, failed checkpoint and true Quit.
- [ ] 1.5 Verify a fresh Alan Dev launch without a project and without host capture permissions.

## 2. Delivery

- [ ] 2.1 Validate OpenSpec and quality, pass CI and resolve review on the final implementation commit.
- [ ] 2.2 After merge, sync verified deltas to canonical specs, check for remaining obligations and archive only when complete.
