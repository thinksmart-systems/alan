# Root, Workstream and worker responsibilities

The Root Agent is the default point of contact. It retains priorities, dependencies and decisions across work it is allowed to see. The desktop can display a local decision to the human without copying project content into another session’s model input or memory. A binding is revalidated at the point of effect. An ambiguous instruction such as "clean those builds" with two candidate projects must not fan out.

A Workstream is durable named work. Its current Agent owns the plan and may do the work itself. When independent evidence is useful it can delegate one bounded level of verification and reconcile the result against the original goal. An idle stream needs no live coordinator. A resumed stream uses the checkpoint and today's grants. A one-off stream archives. A directly launched worker has neither coordination privileges nor an implicit project binding.

Use the existing process tree, leases and task budgets. Preserve cancellation, isolation, taint and receipt provenance down the tree. Do not import a worker transcript into the Root Agent’s conversation. Distinguish reported completion, verified artifacts, merge and deployment. If evidence is stale, missing, truncated or inaccessible, expose the gap. Never infer success from silence or retry an uncertain effect.

The attention policy starts with deterministic evidence. Normal progress is quiet. Coalesce results under their owner. An actionable block can surface immediately, without starting a model turn. Preserve the draft, the original request token and its identity across review. A new boot, changed request, revoked grant or missing owner cannot inherit an answer. A direct visit to the worker and Monitor must remain possible when Root is unavailable.

## Evaluation

Use disposable stores, real processes and a scripted provider. Exercise simultaneous independent work and an unrelated foreground conversation. Compare model calls during idle periods and count distinct requests, duplicate presentations, answered targets and missed decisions. Stress bounded context with more work than fits, verify negative controls and count omitted records. Evaluate native controls against actual Host receipts. Keep corpus, run conditions and limitations explicit. Synthetic measurements cannot establish daily interaction share, real-model judgment or long-term interruption rates.

This implements a bounded slice of [proactive computing](../../../docs/adr/0070-proactive-personal-computing.md) and [the Workstation Host](../../../docs/adr/0073-workstation-host-root-agent-and-reverse-terminal.md). Cross-boot federation, unattended external investigation, write-capable grandchildren and self-activation of new schedules are independent decisions.

## Avoid lossy handoffs

[Witsenhausen (1968)](https://doi.org/10.1137/0306011) gives a counterexample to affine optimality under a nonclassical information pattern. [Ho and Chu (1972)](https://cir.nii.ac.jp/crid/1363951795232425216) studied partial nestedness. If one decision affects what another decision maker observes, the latter has access to the predecessor's information under that condition. See also the [formal definition and assumptions](https://arxiv.org/pdf/1708.03991#page=10). These results concern specific control problems. They do not guarantee efficiency or correctness for language models.

In Alan, use short summaries to allocate attention and pass references to verify claims. Keep the goal with its owner and the retained output with the AgentFS action. The Project Ledger indexes the work. A second database of copies would risk drift. Existing [evidence_refs and goal_ref](https://github.com/thinksmart-systems/alan/pull/1544) resolve under the parent's authority before dispatch. Prefer the immutable child run ID over a reusable stream name. A worker can inspect an authorized sibling's retained action output without importing that sibling's entire conversation. A pinned owner objective is quoted data at a specific revision. Preserve its source across the extra hop without forwarding private assertions or granting access to the goals directory.

Require an explicit gap if the output was not retained. A process exit, status field and model summary cannot stand in for the original output. An action's retained output is still a report from that action. It cannot prove a file, CI status or remote effect that needs independent inspection. An evidence reference conveys no rights. When the owner cannot authorize the relevant evidence, stop or request a scoped review.

### Verifier handoff in P7

A coordinator may ask a second Worker to check the first Worker's observation. Record the run, action and digest of its redacted output on completion. Check the bytes actually read from AgentFS before giving them to the verifier. The coordinator lease already limits launches to four. It owns these receipts and drops them on exit. A repeated completion cannot replace the first observation.

A matching digest proves which observation was read. The owner must still compare the observed file or commit revision with the goal before claiming the artifact is current. A failed check, missing original, changed grant or stale plan requires fresh evidence or a decision.

## Operating limits

Root receives at most eight rows and 4,096 escaped UTF-8 row bytes per source for the Project Ledger, workflow Inbox and local async registry. Headers and explicit omission counts are separate. Scope and digest previews use at most 240 and 320 characters plus an ellipsis. Prefer errors and warnings to normal activity. Count a repeated name once for presentation, retain run IDs for inspection, and retire a terminal PID only if it still owns that name. On a binding change drop the old view. No other project's transcripts are added to the Root Agent’s model input. An incomplete view requires inspection of the original records.

Opt in through the existing Root tool. For example, a bound Root with an admitted task may send this request.

```json
{"role":"reviewer","task":"Review the release evidence and return blockers","stream_name":"release","background":true,"coordinator":true,"read_only":true,"persistence":"persistent"}
```

This example grants no project file access. Supply explicit authorized mounts or evidence when required. A role alone conveys no right to launch Workers. The coordinator can make at most four foreground Worker launch attempts per execution, including failed attempts once admitted. It can pass a previous Worker's run ID to the next Worker in the same execution.

```json
{"role":"verifier","task":"Check the claim against the retained observations","read_only":true,"evidence_refs":["<prior child_run_id>"]}
```

A single-use Workstream lease authorizes the coordinator. Worker admission is bound to the narrowed Process launch document. A Worker shares its coordinator's current task budget and lifetime. The asynchronous coordinator follows the existing Workstream lifetime, independent of the dispatch turn and tied to the Root Process. An idle checkpoint does not confer a fresh lease or extend an old grant. To delegate again on resume, explicitly opt in and revalidate. One-off work remains one-off.

Use up to four references. Require nonblank UTF-8 retained output with at most 4,000 characters per reference and 12,000 combined. A pinned objective contains at most 4,096 characters. Reject oversize input before execution. A missing observation is an evidence gap even when the Process exited normally. The recipient sees the authorized text and provenance at dispatch time. This is a bounded projection, with no permanent access to the originating Agent or private store.

The native Root surface follows verified live Process links or a known same-boot project launch. It groups activity, highlights blocked or uncertain observations and requires explicit selection to answer. Revalidate the request, review token, owner and session when sending. Drop a stale answer draft on replacement. Keep the user's unrelated conversation draft. Alerts use existing snapshots and never schedule an inference. Decisions in Monitor remain available separately. A textual report of a blocker does not automatically become a permission request.

## P4–P7 delivery sequence

Keep the same three owners. The Host records what happened, a Workstream Agent
owns its goal and the Root Agent is the user's entry point. Giving the human
a view of evidence does not add that evidence to another model's context.
P4 and P5 cover explicit user actions. P6 filters attention without initiating work. P7 covers delegation policy.

| Phase | User journey | Acceptance and stop conditions |
| --- | --- | --- |
| P4 · Return to a decision | Answer two identically titled requests in Root. Quit the desktop or restart the Host. Read the two original results in Root. | Keep bounded references, recheck scope and match durable evidence. An uncertain delivery, missing final reply or changed binding cannot become success. No replay, new grants or model turns. |
| P5 · Start work from Root | Choose two projects and goals in Root. Inspect the proposed destinations before dispatch. | Revalidate project, Workstream, grants and goal revision at dispatch. Resolve ambiguity before sending. Compare the same six interactions against the per-project baseline, targeting zero Agent switches and zero misroutes. |
| P6 · Decide when to interrupt | A runner stays queued for an hour, then fails. Waiting stays quiet. A new decision appears once. | First replay a fixed event trace in read-only shadow mode. Compare missed decisions, repeat alerts, idle inference, time to receipt and focus changes. No higher miss rate or automated effects. Recover gaps from original requests. |
| P7 · Coordinate within a Workstream | An existing owner delegates independent checks and reconciles evidence against the goal. Only cross-project conflicts, exhausted authority and unresolved decisions reach Root. | Keep leases, depth, cancellation, taint and budgets. No permanent model per stream. Verify revocation, stale plans, interrupted handoff and duplicate delivery. Check exact artifact revision before accepting work. |

A decision has three separately observable facts. The user selected an original
request, its owner accepted an answer, and a particular input produced a final
reply. A reply is evidence of what was said. Verification of an external effect
still belongs to the Workstream. Persist no answer draft, review capability or
transcript in desktop recovery state. A stale PID, project label, path or latest
message cannot identify the original execution. Reconciliation is read-only.

P4 supports a single directly mounted, durably bound project on the selected
local Host. The desktop retains up to eight references and shows a 180-character
preview. On attach, the Host reconstructs the mount identity and checks the
recorded request, submission, final text digest and completion. It rejects
ambiguous matches, incomplete recordings and scans beyond the history limits.
A user can dismiss a reference without deleting the recording. A failed save
does not undo delivery. Reconnect to check an outcome that was still pending
at attach. No recovery step resends an answer or starts a project Process.

### P5 · Start work from Root

Quick Open offers a separate start action per direct local project. Show the
canonical path, governed access and editable goal. Every edit invalidates
review. Starting creates a fresh scoped project Agent, leaving existing
Workstreams, the Root draft and the selected tile alone. Choosing an existing
named Workstream or resuming a recording still uses its own review path.

The same-user local Host operation binds one submission ID to one reviewed
start per boot. It accepts neither a PID nor a client-selected mount list.
Recheck boot, exact project binding, directory identity and the single active
read/write projection. Use the new session's own namespace to write literal
Agent input. Keep a bounded set of consumed IDs without retaining goal text.
Unknown delivery requires inspection. Never retry automatically or fall back
to foreground submission, saved grants, a different Host or VM placement.

Measure two starts, two answers and two verified replies. Count every change
of the focused Agent including automatic changes. Compare against the three
changes for Root → first project → second project → Root in P4.

### P6 · Decide when to interrupt

Separate connection authority, task activity and human decisions. AgentFS
`waiting` describes a connection on which the owner can grant writes. It
contains no request. Keep Allow writes in the External detail view. Authority
changes still use the connection revision. Derive attention from observed
pending requests on each live Agent. A request keeps its original boot, Agent,
request path and review evidence across repeated observations. A missing
listing is a gap. Re-read the source before acting. No second queue, polling
model or notification side effect is needed.

Use a read-only replay to compare the previous rule with a queued runner, a
failed job, a gap, a recovered decision, duplicate observations and completion.
Check false positives, missed decisions, repeated interruptions, delay from
the first available request, emitted work and focus changes. Exercise the
same projection through live clients across desktop and Host restarts.

### P7 · Route project work from Root

The Root Agent owns the user interaction. For a question it can answer
directly, stay in Root. For project work, first match an authorized owner
and goal. Continue the right Workstream when possible. Start separate work
for independent goals, asking only for missing authority or ambiguous targets.
On the local desktop, `/delegate <goal>` offers available named Workstream
checkpoints on this Host and bound projects eligible for a fresh launch.
A checkpoint keeps the original revision. A new project session requires
explicit review of its folder, access and goal. Cancel keeps the draft.
The directive grants no access, carries no attachments and is never queued
as model input. The picker cannot automatically choose a different owner.

Keep a single writer by default. Independent read-only checks can share a
verified revision. For concurrent edits or a separate branch, choose an
isolated Git worktree only when its base, repository, writable scope and
cleanup authority are established. A worktree neither defines a Workstream
nor grants access. Keep worker writes disabled until qualified separately.
The owner reconciles original evidence and returns the result or the
unresolved decision to Root. Remove only clean, inactive owned outputs after
verified integration. Preserve dirty work and unknown outcomes.

### Recover before routing

A GUI restart can lose a local association while its owner remains live. Use the Host's bounded dispatch record, current grant and directory identity. Scope lookup by boot and active submission. Keep the goal out of the lookup table.

A Host restart ends that conversation's live requests. A Process number may be reused. Resolve an interrupted single-field text form against its scoped recording and current binding. A continuation takes a fresh user message, fresh mount review and the selected source recording. Never replay the goal, an old response or a permission. If evidence is missing, use history for inspection. Do not infer permission from a bookmark.

### Dispatch results at Root

Re-use the local decision reference. An empty request distinguishes a direct
submission from a decision and never matches a question. In this case require
the individual dispatch and reject a decision resume for the same input. A
continuation has its own new submission and recording. Acknowledge only the
selected reference and keep the card if the durable update fails.

If the desktop reconnects before completion, tail the original live owner's
events and recheck the recording when that input settles. Events alone cannot
establish a result. Do not drop older references when the eight slots fill.

The Machine writes the existing final digest and terminal records for
desktop input as well as resumed decisions. Flush the terminal record before
publishing completion. A write failure cannot trigger another submission.

### Address project work in the Root composer

An explicit address in the user's message can select the review that
/delegate would otherwise open through the picker. For example,
“请在 Maple 项目中核对这份报告” addresses a bound project and
“Continue the docs workstream, check the citations” addresses a checkpoint.
Keep the original message intact. Resolve a project by complete directory
components, allowing a parent to distinguish two identical folder names.
Resolve a Workstream by name on the current local Host, never by title or PID.
Require a unique match again at confirmation. A manual choice stays manual.

This first step uses local language patterns. Ordinary conversation goes to
Root. No extra inference, catalog disclosure to a provider or automatic grant
is needed. Explicit steering, commands and Agent-directed messages bypass
selection. A recognized request with competing owners, missing access or
attachments keeps its draft. The review is the point where the user can grant
fresh folder access or authorize continuation. Measure choices and confirmations
separately from changes of focus. Count an unresolved request as incomplete.
