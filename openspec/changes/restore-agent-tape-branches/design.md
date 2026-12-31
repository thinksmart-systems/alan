## Context

[ADR-0078](../../../docs/adr/0078-recoverable-agent-tape-and-fork.md) assigns
state ownership. The old result operation has deployed callers.

## Goals

Reconstruct the same selected effective Tape after Process replacement.
Separate restoration from launch and preserve a verifiable branch lineage.

## Decisions

1. Decode once per recovery. Rebase action evidence once. Restore views from
   those records. Do not read a second, potentially newer recorder.
2. Only publish settled, verified cuts. Persist immutable content before
   linking it. Resolve a selected identity against its authorized scope.
   Exclude execution control. Fail closed on a missing or incompatible root.
3. Start with read-only work under current policy. Keep the v1 operation
   unchanged. A separate versioned operation selects an exact point and
   creates an independent continuation. No file rollback.
4. Gate wider exposure on reconstruction tests. Old readers must fail
   closed on new dependencies. Roll back writers before retiring readers.

## Risks and validation

Use unique markers for A–C, D–F and D′. Verify cold recovery, prefix sharing,
nested branches, stale selections, input retry, interrupted publication and
tampering. Exercise current authorization before publishing client actions.
Measure fan-out, retained storage and cold-read cost before broad enablement.
Unqualified phases stay unchecked. No arbitrary tool pauses or writable forks.
