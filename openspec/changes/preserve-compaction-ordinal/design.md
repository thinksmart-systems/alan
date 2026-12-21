## Context

Recovery persists a new rollout containing the latest summary and retained
messages. Counting records in that new file loses the earlier boundaries.

## Decision

Use an optional nonnegative `compaction_count` on each compacted item.
The existing writer snapshots the Tape counter with the retained messages.
Replay restores the ordinal and normalizes the retained item before the next
rollout is persisted. Legacy records advance once per observed boundary.
The counter saturates on overflow. Attempt and skip events alone do not count.

## Alternatives and rollback

Counting attempts includes retries and interruptions. Retaining every old
summary would also keep redundant history. Previous readers ignore the new
field, so rollback keeps the old summary behavior but can lose the ordinal.
