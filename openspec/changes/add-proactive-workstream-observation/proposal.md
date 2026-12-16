# Observe an integration repair across authorized projects

## Why

After one application fixes an integration mistake, a maintainer still has to
remember the other consumers and check each one. A merged fix is a useful
lead. A dependency match alone cannot tell us which callers are affected.

The first question is deliberately narrow. When an application corrects
where it writes an Alan persona, which other authorized callers supply role
text that the selected Host will ignore?

## What changes

- Extend the existing foreground GitHub watcher with an opt-in, read-only
  observation for a bound project. Preserve ordinary self-iteration behavior.
- Check confirmed merge evidence against explicitly selected consumer snapshots
  under a bounded delegation. Keep the result inspectable even when no decision
  is needed. Surface at most one non-blocking proposal for the same finding.
- Start with an offline replay, then verify the explicit watcher. A successful
  replay establishes only the tested case.

## Impact

The proposed delta belongs to the [file server plugin contract](../../specs/file-server-plugin-contract/spec.md).
It uses the existing workflow, Workstream and Inbox owners. No existing change
is superseded. See [design](design.md) for the source revisions and limits.

Planning only. No watcher starts, schedule is installed, grant is issued or
product behavior changes on merge. Implementation follows the
[delivery map](../../../docs/adr/0068-personal-computing-and-composable-intelligence.md)
and requires separate approval.
