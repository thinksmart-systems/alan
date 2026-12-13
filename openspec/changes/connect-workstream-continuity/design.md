## Decisions

Use a project-scoped `/mnt/work` FileServer for authorized discovery and owner requests. Project the existing Ledger, including isolation, lease, `rollout_ref`, `last_checkpoint_ref`, `model_override` and `budget_profile` when available. Join current boot and PID through runtime state. A numeric PID, project path or rollout title alone never identifies a live target.

Root accepts explicit creation requests with request identity, scope and constraints. Return a child reference or a pending or refused result. Correlate subsequent state by request. Natural language can steer current work, queue, parallelize, route, resume or prompt for clarification. Surface the choice and a correction path before consequential effects. Preserve direct focused input and existing routefs handoffs via Root (log, two hops, dead-letter).

## Recovery

Separate dialogue rollback, fork, previewed file restore and explicit external compensation. Re-read current files and effect status before applying a preview. A local checkpoint cannot reverse a push. Keep the domain receipt as evidence and store references with work. Release model execution while waiting for a provider event. On a missed event reconcile from the owner on reconnect, within budget. No model polling loop.

## Migration

Keep old history readable with explicit missing fields. Disable operations lacking identity or provenance. No GUI database or transcript copy.
