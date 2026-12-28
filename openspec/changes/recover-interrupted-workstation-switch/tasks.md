## 1. Containment and regression

- [x] 1.1 Reproduce normal rollback, a child exit between renames and post-activation cleanup failure in disposable Workstation tests. Add reset with purge off and on.
- [x] 1.2 Guard boot, snapshot, rollback and reset against unresolved or incomplete disk layouts. Keep first provisioning working. Expose an actionable read-only status for legacy remnants.

## 2. Recovery

- [ ] 2.1 Implement one lock-held switch and restart path shared by rollback and reset. Interrupt before and after each durable step, including recovery itself.
- [ ] 2.2 Reconcile platform generation, metadata and any authorized purge. Report applied, blocked and cleanup-pending outcomes through CLI and desktop without retrying a completed switch.
- [ ] 2.3 Verify all markers and bytes across image, rootfs, personal files and cache. Check snapshot retention, lock contention, failed sync, read-only retirement, legacy ambiguity and unchanged Host project files.

## 3. Verification and closure

- [ ] 3.1 Exercise disposable real macOS and Linux backends separately through the workstation CLI. Record backend, filesystem, interrupted step and second restart. Keep unavailable coverage explicit.
- [ ] 3.2 Run focused tests, just fast-check, just openspec-check, applicable formal checks and just quality. Record operated runtime and residual limits.
- [ ] 3.3 Complete PR review and CI. After merge, coordinate the placement delta, sync the canonical requirement and archive.
