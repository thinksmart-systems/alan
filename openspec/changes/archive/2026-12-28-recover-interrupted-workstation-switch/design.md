## Evidence and boundary

In a disposable macOS arm64 copy of the [disk module](https://github.com/thinksmart-systems/alan/blob/6d99ed73dc5f027c31ab8a5b8faa2426b103c4c6/crates/os-host/src/workstation_vm/disk.rs#L466-L486)
a child exited between the two renames. A new process acquired the lock and
[provisioned](https://github.com/thinksmart-systems/alan/blob/6d99ed73dc5f027c31ab8a5b8faa2426b103c4c6/crates/os-host/src/workstation_vm/disk.rs#L142-L177)
an empty personal directory while both old and staged markers survived.
An injected cleanup error after activation returned an error with the restored
marker already active. This exercises the module only. Normal rollback restored
the expected bytes. The same swap serves reset.

## Smallest safe sequence

1. Before any initialization or mutation under the lock, distinguish a genuinely
   new layout from missing or incomplete storage. A lock file and empty staging
   directories alone are normal. Never fill in a missing image on an existing
   damaged disk. For legacy ambiguous remnants, block and retain all candidates.
   Read-only status reports the condition without repairing it.
2. Stage a complete replacement on the same filesystem. Validate and flush the
   staged tree. Persist one bounded, versioned pending operation outside the
   swappable disk using atomic replacement and directory sync. Record a unique
   operation ID, kind, source snapshot if applicable, expected old and new
   directory identities and explicit purge intent. Derive staging names from
   that ID. Validate ownership, identities and completeness before moving data.
3. Move the original to its reserved backup, then activate the staged directory.
   Sync both affected parent directories at each boundary. Determine the
   result from observed identities under the lock, even after an I/O error.
   Never pick by mtime, latest snapshot or the mere presence of a directory.

| Observed layout for that operation | Recovery |
| --- | --- |
| Old active, new staged | Keep old. Abort the uncommitted switch. |
| No active, old in backup, new staged | Restore the validated old directory and abort. |
| New active, old retired or already cleaned | Finish activation metadata once. Never repeat the swap. |
| Missing proof, contradictory versions or unrecognized layout | Block boot and mutations, retain candidates and report a repair diagnostic. |

4. Before allowing boot, reconcile [Apple generation and capture state](https://github.com/thinksmart-systems/alan/blob/6d99ed73dc5f027c31ab8a5b8faa2426b103c4c6/crates/os-host/src/workstation_vm/substrate_apple.rs#L50-L73)
   and [Workstation metadata](https://github.com/thinksmart-systems/alan/blob/6d99ed73dc5f027c31ab8a5b8faa2426b103c4c6/crates/os-host/src/workstation_vm/mod.rs#L607-L670).
   A failure here blocks boot with the applied state visible. Do not reuse
   a stale container. Retry reconciliation against the same operation.
5. Retire only owned remnants after the result is known. A failed retirement
   leaves cleanup pending. Acknowledge this separately from activation in
   status, CLI and desktop. Never continue a destructive purge against newly
   created snapshots. Bind an explicitly authorized purge to its original
   snapshot set or block later snapshot creation until reconciled. Sync the
   final metadata and directories before clearing the pending operation.

No unmarked downgrade while a switch is pending. For rollout, first ship the
missing-disk guard and recognition of the pending format. If recovery is
disabled later, keep the guard and reader. Process-exit tests alone provide
no evidence of power-loss durability.
