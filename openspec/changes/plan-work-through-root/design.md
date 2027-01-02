# From a request to a verified result

## Ownership

Root is the primary conversation. It tracks priorities, dependencies, unresolved
decisions and bounded summaries within its current authority. A local user can
see evidence in a window that the Root model has no permission to read. Filter
each projection at its source and authorize evidence transfer separately.

A named Workstream's current Agent owns local planning, execution and reconciliation.
An idle Workstream needs no resident coordinator. Reuse the existing lease,
shared task budget, cancellation tree and one level of read-only verification.
An authorized writer does the editing. A Worker may check observations.
The Host owns admission, mounts and isolation. The desktop owns presentation.

Keep the original goal with its owner. Use the Project Ledger, recorded actions,
checkpoints and rollouts for continuity. Carry references to exact revisions.
Summaries allocate attention. Inspect the originals to verify claims. Never
copy entire project conversations into Root or add a second global task store.
Keep existing bounds and show omitted counts, unavailable sources and uncertainty.

## P9 · Decide how to handle one goal

Preserve explicit commands, Agent overrides, steering, direct messages and
`/delegate`. This work does not activate [command classification](../qualify-agent-input-routing/tasks.md).
Keep the existing fast path for an exact address without an extra model call.
An inferred plan is a proposal over eligible candidates. Revalidate it where
the effect happens. An unknown candidate or malformed proposal cannot launch work.

| Observation | Choice |
| --- | --- |
| Answerable question or progress check | Answer or inspect authorized records without creating a task |
| Matching live goal and revision | Reuse its owner. Distinguish a status query from new instructions |
| Eligible stopped work | Resume the exact reviewed checkpoint with current grants and a fresh lease |
| Independent objective | Choose one-off work unless continuity or coordination warrants a named stream |
| Ambiguous owner, changed objective or missing authority | Hold the draft, identify the unresolved choice and ask only for what is missing |
| Several explicit independent goals | Hold through P9. P10 may propose a split for review |

A saved authorization must cover the specific operation, resource and lifetime.
Continue to review fresh folder access, the exact goal and the selected checkpoint
as required today. A model choice, project binding or earlier approval cannot
create authority. Confirmations and user corrections count separately.

### Select a working copy

Use [write isolation](../../../crates/agent-engine/src/runtime/write_isolation.rs)
and the [Host workspace manager](../../../crates/os-host/src/cow_workspaces/mod.rs).
Read-only work can share a verified revision. Serialize coupled writes even
when different grants alias a directory. Allow independent isolated edits only
after checking the repository, base, writable paths, handoff and cleanup owner.
Check the actual mode after contention changes the allocation.

A copy-on-write snapshot can include uncommitted files. A request for a clean
commit or a Git branch needs evidence of that exact base or branch. On mismatch
hold or queue the work. Preserve a patch if concurrent edits invalidate sync-back.
Keep unsubmitted work when the goal prohibits committing. Recheck integration,
ownership, clean state and active use before reclaiming a worktree or build output.
Preserve branches and uncertain outcomes.

## P10 · Coordinate a small set of goals

Start on one local Host with two independent reads. Distinguish “check A and B”
from “fix A using B as a reference”. The latter gives no write intent for B.
Review the decomposition in Root. Include the original constraints in each
applicable goal without sharing unrelated project content.

Associate each child with the parent request, immutable subgoal revision, project,
execution owner, dependencies, budget and individual submission receipt.
Check available execution capacity and durable reply slots separately. Stage
excess work or surface the limit. Never evict an older reply. Prove reconstruction
from existing evidence before extending storage. Specify any missing durable
fields, compatibility and recovery in the owning contract before writing them.

Add independent writes after P9 isolation passes. Support simple ordered
dependencies on verified revisions before considering general scheduling.
Reject cycles. If all targets must be ready, preflight them all before starting.
Explain partial completion when cross-project rollback is unavailable.
Reconcile each accepted submission after reconnect. A PID identifies a Process
only within its boot. Unknown effects need inspection before any retry.

## P11 · Verify the work

Use the original objective and applicable assertions from the first P9 slice.
P11 adds independent checks and bounded correction. Use `goal_ref` and
`evidence_refs` within the owning execution. Resolve fresh durable evidence
after restart. A digest authenticates the observed bytes only within its
provenance. It cannot establish that a changed artifact still passes.

| Claim | Evidence required when the user requests it |
| --- | --- |
| Turn finished | Exact dispatch, final digest and successful terminal record |
| Regression fixed | Reproduction, relevant change and passing check on that change |
| Tests passed | Tested revision or working-copy identity, command, result, coverage and skips |
| Merged | Remote PR, intended target and observed merge commit |
| Released and exercised | Published manifest, matching build and observed behavior on that build |
| Acknowledged | User action persisted against that individual result |

A failure with a known, reversible remedy may go back to its owner once under
the same budget and scope. Recheck independently. Stop on drift, revoked access,
uncertain effects, exhausted budget or another failure. Never weaken a requirement
to obtain a pass. Evidence that publication occurred gives no permission to publish.

## P12 · Decide when to interrupt

Use AgentFS events and the existing Inbox and desktop attention paths. Coalesce
normal progress by goal. Keep each request's identity, revision and evidence.
Surface the consequence, uncertainty and one decision when human input blocks
progress. Preserve draft, focus, Monitor layout and direct inspection. Snoozing
changes reminders only. Cancellation follows the execution tree.

Reconcile missed events on reconnect. An observation gap is visible even when
it needs no prompt. No change means no inference. Follow [ADR-0070](../../../docs/adr/0070-proactive-personal-computing.md)
for standing intent. The [external observation proposal](../add-proactive-workstream-observation/proposal.md)
retains its own activation decision.

## Qualification and rollback

Freeze expected actions, forbidden effects, ambiguity labels, provider settings
and cost and latency bounds before measuring candidates. Start with at least
60 single-goal cases, ten each for direct answer, inspection, live reuse,
checkpoint continuation, new work and clarification. Include both languages,
paraphrases, quoted instructions, similar names and stale bindings. Add separate
multi-owner and denial cases. Compare the existing rules and candidate on the
same inputs. Shadow evaluation cannot dispatch, mutate projects or ask for grants.

Proposed launch targets are at least 95% correct proposals on unambiguous
positive cases and zero misroutes, authority violations, duplicate effects
or lost verified replies in the safety suite. Publish denominators, failures,
unnecessary clarifications and abstentions. Require a separate activation
decision after qualification. Keep manual review available and allow disabling
new planning without losing already accepted work or receipts.

Compare manual project switching, separate addressed requests and one planned
request on matched tasks. Count every visible focus change, including automatic
ones. Report gaps and paired differences. Count confirmations, interruptions,
misses, duplicate prompts, manual rescues, time, calls and cost separately.
A correct clarification is a routing success only. Count every valid request in
the completion denominator. For the Root-only target of 95%, require verified
completion without a project picker, child visit or manual rescue. Treat missing
required checks and unresolved work as incomplete. Report real-model results
separately from scripted fixtures.
