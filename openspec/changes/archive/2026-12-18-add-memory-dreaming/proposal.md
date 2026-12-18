## Why

Alan's runtime memory is currently forward-only and online-only: turn-end promotion inspects only active-turn user messages (missing tool calls and tool results where verified commands, pitfalls, and fixes actually occur), `inbox/` candidates staged before compaction have no background consumer, and injected bootstrap files (`USER.md`, `MEMORY.md`, `handoffs/LATEST.md`) are mechanically head/tail truncated at 2,000 characters instead of being consolidated into a compact navigable index backed by linked topic pages. As a result, in-session mistakes persist uncorrected across Agent Processes, while adding manual maintenance commands or noisy per-run logs would impose unnecessary cognitive load on the user.

## What Changes

Add automatic, zero-config offline memory consolidation ("dreaming") with a single concise daily morning alignment brief:

- **Automatic opportunistic consolidation (no daemon, no manual setup)**: When an Alan instance observes unconsolidated finished rollouts or pending `inbox/` items past a quiet threshold, it runs a bounded, non-blocking, cancellable background consolidation pass using existing `Connection Service` profiles under a built-in safety budget.
- **Ground-truth rollout export & two-phase single-writer commit**: Read finished rollouts (`USER`, `AGENT`, `TOOL CALL`, `TOOL RESULT`, secret-scrubbed) as untrusted read-only input. Read-only Analyze workers verify existing claims and extract durable lessons; a single Organize writer merges duplicates, drains `inbox/`, maintains `topics/<slug>.md` with `[[slug]]` cross-links and a compact `_index.md` catalog, preserves temporal history (`was X until <date>`) and unresolved `CONFLICT:` markers without overriding user-confirmed facts or `/summary` edits, and commits atomically with `.revisions/` / `alan-memfs` rollback snapshots.
- **Concise daily morning brief**: At most once per local day, on the user's first Alan session after a configurable local morning time (defaulting to `09:00` in the user's local timezone), if meaningful memory changes or conflicts occurred since the previous brief, Alan presents one short plain-language alignment brief so the user can confirm or correct items naturally in conversation. When nothing changed, Alan stays silent.
- **Progressive disclosure**: Routine consolidation runs silently without per-run inbox spam or mandatory CLI flags. Existing `/summary` and `alan memory show|revert` remain the inspection and rollback escape hatches, with a minimal `alan memory dream` command reserved only for manual troubleshooting.

## Closure boundary

Deliver automatic domain-scoped consolidation, `_index.md` + `topics/<slug>.md` navigation integrated with existing BM25 + CJK recall, and the local-timezone daily morning brief backed by existing `System Store` rollouts, `alan-memfs` / `.revisions/` snapshots, and `Connection Service` profiles.
Exclude ambient OS daemons, mandatory cron/launchd workflow setup (`init-dream`), multi-agent dynamic workflow scripting engines, cloud memory sync, and external document-room ingestion ("Knowledge Wiki" over arbitrary third-party corpora).

## Capabilities

### Modified Capabilities

- `runtime-memory-contract` adds automatic opportunistic rollout-grounded dreaming, two-phase single-writer atomic consolidation, conflict/superseding rules, `inbox/` drainage, and built-in budget/untrusted-input boundaries
- `runtime-memory-surfaces` adds `_index.md` and `topics/<slug>.md` wiki navigation surfaces, compact index-first bootstrap budgeting, and the timezone-aware daily morning alignment brief

## Impact

Extends `crates/agent-engine` (rollout export, opportunistic dreaming scheduler, Analyze/Organize pipeline, index-aware bootstrap and recall, morning brief synthesis), `crates/memfs` (atomic multi-file commit integration), and `crates/alan` (minimal troubleshooting `alan memory dream` escape hatch and morning brief config). Preserves all ADR-0006, ADR-0024, ADR-0061, and ADR-0068 invariants: no ambient daemon, no global conversation manager, no implicit Host directory discovery, and no broadening of execution grants.
