## Context

A grant authorizes an export. Neither a snapshot identifier nor an evidence reference
can grant access. Rollout and checkpoint remain Agent Machine evidence. Workspace
evidence describes file changes only. Keep the existing native clone adapters and the
private System Store staging boundary.

## Decisions

1. Preserve patch and scorecard compatibility. Store a versioned manifest of changed
   relative paths with base and result identities plus independently recoverable result
   content, including executable mode, links and tombstones. Never substitute newer
   Host bytes for missing base content. Validate the capture before retiring its clone.
   Protect failed deliveries across normal exit and dead-instance cleanup. Old patches
   remain readable without inventing missing content.
2. Freeze one private tree per executable comparison before giving any contender write
   access. Share that input across candidates and release it on success or cancellation.
   A nested fork snapshots the parent's current bytes, keeping the ultimate Host target
   separate. A fallback must preserve the input or refuse. No new Process identity.
3. Stage the reviewed change before writing. Serialize cooperating Alan writers and
   recheck affected identities at application. Persist intent before mutation, then
   account for the observed outcome including interrupted or uncertain paths.
   Diagnosis is read-only. Never replay, overwrite or roll back on startup. Independent
   native writers can race a last check. This offers detection and recovery, without
   claiming atomic publication across a Host directory or power-loss durability.
4. Keep raw paths and payloads behind the Host adapter. Project compact status through
   the existing file service when a branch has recovery evidence. Keep mount grants,
   sandbox checks, explicit sync and the VCS/cache exclusions in force.

## Delivery and trade-offs

Land evidence first, then common inputs, then guarded delivery and inspection. Bound
storage to selected changes and active forks. Retaining an unresolved clone costs disk
but protects the only copy. Use real temporary trees and injected failures. Exercise
both the native path and deterministic fallback. Run the normal quality and test gates.

## Follow-up decisions

Measure cold and warm Rust builds (elapsed time and disk growth) before adding an
independent build-cache lifecycle to the container execution proposal. Keep per-turn
rewind deferred until retention, consent and restore semantics have a separate change.
No shared writable target directory, distributed Store, or command-by-command history.
