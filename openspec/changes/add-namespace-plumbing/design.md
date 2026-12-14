> **Deferred.** See [scope and conditions](proposal.md) before taking up this work.

## Decisions

Open one Namespace view per selected target, allowing side-by-side inspection. Label Client attachment, Process inventory (`/proc/<pid>/namespace` where authorized) and Host grants separately. Resolve paths relative to the selected boot and principal. Project structured forms and raw file views through the same owner checks. A failed listing can coexist with a valid grant. Show the specific error and never fall back to a host filesystem read.

Adapt [Plan 9 plumbing](https://9p.io/sys/doc/plumb.html) to scoped descriptors. Accept source, semantic type, namespace path or URI, selection range, version and intent. Filter registered application handlers by declared accepted inputs and current visibility. Prefer explicit handler, then configured deterministic rules, then an unambiguous type match. Prompt when unresolved. A later qualified evaluator may suggest a choice.

## Boundaries

Plumbing selects a consumer. The consumer resolves the reference in its own scope and obtains fresh authorization for effects. Keep task delegation with Root, including routefs bounds. Treat URI contents as data. Never interpolate a shell command or allow recursive dispatch loops.
