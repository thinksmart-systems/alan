## Why

Rollouts from different projects share a history directory. A working directory or a model citation cannot identify which Memory Store may consolidate a recording.

## What Changes

Record an optional opaque store identifier in the rollout header. Preserve eligibility on recovery only for the same writable store. Apply the same selection to Dream processing and its progress and evaluation views.

## Impact

Updates `runtime-memory-contract`. The tests use isolated local state and deterministic model responses.
