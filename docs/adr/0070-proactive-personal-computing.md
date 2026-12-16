# Proactive personal computing

Accepted direction. Extends [ADR-0068](0068-personal-computing-and-composable-intelligence.md)
and preserves [app ownership](0069-app-fileserver-and-thin-ap-client.md).
This decision enables no new behavior or access.

## Problem

When one app fixes how it supplies an Agent Definition, someone has to remember
which other apps use the same contract, inspect their callers and decide which
ones need attention. A notification for every merged change leaves that work
to the user. A shared SDK version alone proves very little.

The goal is to remove that coordination work. A user could delegate “watch
for the same integration mistake in these projects” once. On a later repair,
Alan would check the other authorized callers, leave unaffected projects alone
and bring back a specific decision with evidence.

## Decisions

1. **Keep intent across executions.** A named Workstream and its Project
   Ledger track the work. Memory may explain why it matters. Each execution
   must establish current authority independently. A remembered wish, a
   previous approval and text in an observed document cannot grant access.
2. **Observe cheaply.** Prefer a domain revision, journal entry or existing
   workflow trigger. Check scope, freshness and duplicates before spending a
   model call. When nothing changed, do nothing. If a source is unavailable,
   retain the gap and resume from verified evidence when access returns.
3. **Let Alan start a bounded investigation.** Within a confirmed delegation
   an ordinary Agent Process can ask a new question without a fresh prompt.
   Use the existing workflow and Workstream owners for execution, budgets,
   cancellation and recovery. Check each target separately. Leave calculations
   and changes with the domain owner. Proposing a new schedule or a broader
   scope requires a separate decision before activation.
4. **Minimize interruptions.** Do routine, already delegated work quietly
   when the result can be verified. Keep receipts inspectable. Show a proposal
   where the user can act on it, with the affected target, evidence, uncertainty
   and one next decision. Group duplicates. Escalate an unresolved gap when it
   blocks the goal. Never report incomplete coverage as an all-clear.
5. **Preserve control.** Let the user inspect, pause or end the work. Recheck
   scope and target revision before an effect. If completion is uncertain,
   reconcile with the owner before retrying. Feedback can improve relevance
   within scope. It cannot silently install a trigger, retain an app or
   authorize publication.

## Lifetime and ownership

A window may close while its owner continues. Quitting the owning Host ends
its managed work. A separately confirmed OS schedule can start a fresh run
under its own authority. Losing an app connection does not permit reading its
private backing store. Cross-project work needs explicit access to each source
and permission to bring the relevant evidence to the destination.

These responsibilities fit existing Processes, file services, project records
and the Inbox. Keep the first check with its existing owner. Do not introduce
a global observer, shared conversation, second scheduler or a mandatory event
protocol for apps. A temporary view can disappear while an authorized record
of the work remains with its owner.

## Evidence for delivery

Start by replaying one historical repair. Can Alan distinguish an affected
caller from a corrected caller and a non-user of the contract? Can it remain
quiet on replay and admit missing evidence? Then verify the same behavior
under an explicitly started watcher, real cancellation and restart.

Measure missed findings, false alarms, repeated interruptions, model usage
and the steps the user still performs from change to verified outcome. Compare
against the same task done manually. Count silent failures as failures.
Keep the [daily-use acceptance gates](../../openspec/changes/qualify-personal-daily-development/acceptance-matrix.md).

Cross-app investigation, feedback-driven changes to future checks and creating
a temporary tool each need a demonstrated user task and separate acceptance.
This direction does not activate automatic input routing, federated namespaces
or the Live Apps runtime.
