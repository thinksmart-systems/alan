# Preserve compaction ordinals during recovery

## Why

After a restart the Agent Machine retains the current summary but reports zero
compactions. In a long-running task this restarts the numbering of handoffs
and breaks continuity checks.

## What Changes

- Save the cumulative compaction count on the existing committed rollout item.
- Restore that count when replaying the item, including a second restart.
- Accept historical items without a count.

## Impact

Affects the runtime memory contract and Agent Machine recovery. Rollouts
remain readable without migration. A historical snapshot that already lost
earlier boundaries cannot recover their original count.
