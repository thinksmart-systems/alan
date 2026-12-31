# ADR-0078 · Recoverable Agent Tape and independent Fork

Accepted direction, 2026-12-31. Refines [ADR-0055](0055-agent-machine-composes-typed-capabilities.md)
and [ADR-0062](0062-project-workstreams-ledger-and-stateful-cron-streams.md).
The [delivery checklist](../../openspec/changes/restore-agent-tape-branches/tasks.md)
tracks the supported subset.

## Decision

An Agent Process can disappear after a committed boundary. Another Process
must be able to reconstruct the same effective Tape there without executing
a model, tool or effect. Process death during a transition can leave an
unknown outcome. Keep evidence of that outcome and require reconciliation.

| Owner | State | Replacement and Fork |
| --- | --- | --- |
| Agent Tape | Ordered rich messages, paired tool results, context items, retained range, summary and provenance restrictions | Reconstruct the selected prefix and verify its coverage |
| Rollout | Ordered execution records for a particular run, including effects, observations, waits and decisions | One verified input to reconstruction. Never execute records on read |
| Durable checkpoint | Version, source identity, committed cut and integrity of reachable records | Pins the exact prefix even after the source advances |
| Agent Machine | Working Tape, transition cursor, derived indexes and caches | Rebuild working state. Discard provider handles and caches on Fork |
| Process and services | PID, live commands, connections, grants, pending replies, leases and spending authority | Allocate anew under current policy. Never transfer with history |
| Workstream | Goal, participants, evidence links and selected execution | References per-Agent histories. No merged writable Tape |
| Desktop | Selection, draft, viewport and comparison | Reading and focusing never change the execution |

The AgentFS Tape root identifies a view. Its rollback guard, a confirmation
record and a Workstream recorder revision each keep their own semantics.
None alone proves that a replacement Process could reconstruct this cut.

## Operations

* Resume continues the same work with durable obligations and accounting.
* Delegate assigns work with an explicit input and a reporting relationship.
* Start from result quotes the selected answer as new input. Existing v1
  clients using /mnt/work/fork retain this behavior.
* Fork selects a settled point C and starts independent history. If the
  source reaches F, a child sees A–C, then its own D′. Nested branches
  resolve the pinned ancestor, never the current source head. Fork does not
  revert files or reproduce the historical environment.

## Commit and recovery

Validate the live effective state against durable records. Missing evidence,
an unsupported retention boundary, unresolved calls or a lossy result make
a point unavailable. Keep ordinary work and existing Resume available when
possible. Publish immutable data before its reference. Bind selection to
the authorized source, validate again at launch and reject mismatches.
A hash verifies bytes. It never grants access. A published branch retains
its ancestor data independently of the source recorder. Reclaim only data
proved unreachable from retained heads, selections and readers.

A branch inherits historical facts with their restrictions. Outstanding
approvals, effects, resumable requests, child ownership and budgets stay
with the source. Apply current admission and cost controls. Current files,
tools and memory may differ. Expose that boundary before accepting input.
Restoring the same effective Tape promises neither identical model output
nor an isolated filesystem.

## Consequences

A text transcript, raw recorder copy or recorded final answer cannot
implement Fork. Old evidence without a verified cut remains readable.
Writers and readers must distinguish new references and reject unknown
versions. Disabling publication is safe. Retain compatible readers and
pinned objects for existing branches. Never silently fall back to the
latest point, result quoting or a fresh conversation.
