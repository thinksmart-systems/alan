## Why

A stopped Workstation can lose its active disk name between two directory renames.
On the next boot, provisioning can initialize an empty disk. Cleanup failure after
activation can also report an error even though rollback took effect.

## What Changes

- Recover interrupted rollback and reset under the existing per-Workstation lock.
- Separate activation, required platform reconciliation and optional cleanup.
- Preserve ambiguous layouts for inspection. Distinguish them from first creation.

## Impact

Extends the offline private disk behavior in the active
`add-local-vm-workstation-and-browser` change. That change owns placement and
the ordinary snapshot lifecycle. This delta owns interrupted replacement.
Affects Workstation storage, status and CLI / desktop feedback. No project
writes, remote replication, live snapshots or new storage service.
