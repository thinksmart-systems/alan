## 1. Containment and regression

- [x] 1.1 Reproduce normal rollback, a child exit between renames and post-activation cleanup failure in disposable Workstation tests. Add reset with purge off and on.
- [x] 1.2 Guard boot, snapshot, rollback and reset against unresolved or incomplete disk layouts. Keep first provisioning working. Expose an actionable read-only status for legacy remnants.

## 2. Recovery

- [x] 2.1 Implement one lock-held switch and restart path shared by rollback and reset. Interrupt before and after each durable step, including recovery itself.
- [x] 2.2 Reconcile platform generation, metadata and any authorized purge. Report applied, blocked and cleanup-pending outcomes through CLI and desktop without retrying a completed switch.
- [x] 2.3 Verify all markers and bytes across image, rootfs, personal files and cache. Check snapshot retention, lock contention, failed sync, read-only retirement, legacy ambiguity and unchanged Host project files.

## 3. Verification and closure

- [ ] 3.1 Exercise disposable real macOS and Linux backends separately through the workstation CLI. Record backend, filesystem, interrupted step and second restart. Keep unavailable coverage explicit.
- [x] 3.2 Run focused tests, just fast-check, just openspec-check, applicable formal checks and just quality. Record operated runtime and residual limits.
- [x] 3.3 Complete PR review and CI. After merge, coordinate the placement delta, sync the canonical requirement and archive.

## Qualification record

[PR #1639](https://github.com/thinksmart-systems/alan/pull/1639) passed CI
and review at `34d156a1a` and merged as `89c5b3e77`. The placement proposal
retains its ordinary snapshot lifecycle. This delta adds only the recovery
invariant.

- The arm64 macOS CLI used APFS clonefile on stopped disks. Apple Container
  was unavailable, so the real macOS guest part of 3.1 remains unqualified.
- The [Linux Guest trial](https://github.com/thinksmart-systems/alan/actions/runs/52238023381/job/161540775478)
  passed the child-exit test and `scripts/harness/workstation_cli.py <binary> --boot`
  on Btrfs with libkrun KVM and FICLONE. Real VM startup exposed missing
  block support and an incorrect BusyBox applet name. Both were corrected.
- Both platforms covered stopping between renames and after activation.
  Each layout was opened twice. The CLI checked retained data, five
  snapshots after ordinary reset and zero after explicit purge. Only the
  Linux trial booted a guest, twice for each layout.
