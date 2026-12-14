## Decisions

Use a project-scoped `/mnt/work` FileServer for authorized discovery and owner requests. Project the existing Ledger, including isolation, lease, `rollout_ref`, `last_checkpoint_ref`, `model_override` and `budget_profile` when available. Join current boot and PID through runtime state. A numeric PID, project path or rollout title alone never identifies a live target.

Root accepts explicit creation requests with request identity, scope and constraints. Return a child reference or a pending or refused result. Correlate subsequent state by request. Keep work selection explicit. A routing evaluator is outside this change. Preserve direct focused input and existing routefs handoffs via Root (log, two hops, dead-letter).

## Recovery

Restoring a command creates an editable draft with its source. Dialogue recovery leaves files and external effects intact. Refuse file restoration without a separately authorized current diff. A local checkpoint cannot reverse a push. Leave ambiguous external outcomes for owner reconciliation or explicit human resolution. Keep the domain receipt as evidence and store references with work. Release model execution while waiting for a provider event. On a missed event reconcile from the owner on reconnect, within budget. No model polling loop.

## Migration

Keep old history readable with explicit missing fields. Disable operations lacking identity or provenance. No GUI database or transcript copy.

## Rollout writer ownership

Stage each rollout privately in the same directory. Take the exclusive
writer lock on Unix and flush the header before publishing the JSONL
name without replacement. Retain the same open file until the writer
drains. The history reader uses a nonblocking shared lock on the
file it is reading. A live recorder can still be inspected. Ownership
errors yield an unknown observation. Clients must withhold continuation
for live or unknown rows. The Host checks again when resolving a request
and when loading the selected path, including the default selector.

This is a cooperative writer protocol. It cannot identify an older Host
that never took a lock. A reader talking to an older catalog treats an
absent field as unknown. Do not equate an available recorder with authority
over the corresponding work, mounted files or effects.

## Dispatch evidence

Read `active` and `recent` in one registry observation per project Root
at `/mnt/work/catalog`. Match boot, Root PID, child run and action before
linking an operation. The active set also needs a fresh Process observation
before focus. Terminal rows include the historical child PID only for
correlation. They never offer focus or prove delivery. The Root registry
retains up to 64 recent terminal rows, so eviction, shutdown or a missing
row cannot establish failure or authorize another dispatch.

Compare the project-scoped opaque rollout reference with the Ledger when
available. Neither source substitutes for the other. The Ledger may advance
between observations, and a terminal attempt can lack a checkpoint. Do not
expose summaries, workspace paths or merge handoffs in the dispatch index.

For a child executed through Process, use the recorder UUID returned by
that executable. The supervisor associates it with the matching child run.
Resolve a unique local recorder with that UUID and verify the header and
Process path. Other boots can reuse the same PID. Timestamp ordering cannot
resolve this ambiguity. The optional field is internal to a single boot
whose reader and writer upgrade together. Earlier terminal records remain
readable. Missing evidence cannot manufacture a checkpoint, even if the
Ledger still retains one from a previous attempt.

## Interactive checkpoint validation

At settlement, write checkpoint evidence with the stream transition.
The fingerprint covers the project key, stable stream name, recorder
filename and bytes. A record can retain an earlier pointer without a
verified checkpoint for the last attempt. Explicitly mark evidence
unavailable in that case. The catalog can project the scoped fingerprint
and opaque references. Neither grants access to the underlying file.

Before interactive continuation, acquire the writer lease and re-read
the record and current project binding. Check live mounts and budget.
Verify the selected recorder directly under the configured rollout
directory before allocating a workspace. Reject missing, legacy or changed
checkpoint evidence without advancing state. A pre-created idle stream
with no previous attempt is eligible for a first launch. A Cron rewrite
that changes the recorded bytes requires new owner evidence. This check
covers cooperative writers under the stream lease. It does not lock the
entire Host filesystem through Process startup.

## Keep completed work

An authorized local client writes a typed request to `/mnt/work/promote`.
Use the current project Root, one completed dispatch from its recent
registry, its opaque rollout reference and a new display name. Root
validates the boot, project, Root and child PIDs, action ID, child run and
stream key. It checks the archived read-only one-off record, matching
checkpoint bytes and binding under the writer lease. A live, unavailable,
superseded, scheduled or isolated workspace is ineligible for this operation.

Promotion changes one archived record to persistent and idle with a
display name. The stable stream key still identifies its lease and history.
No grant, tool execution, child or model call is required. Match the Root
input completion by submission ID and refresh the Ledger. An accepted write
alone cannot confirm promotion. Losing the recent dispatch leaves the old
history readable without offering this action.

### Explicit checkpoint selection

A local client can submit a versioned request to `/mnt/work/resume`
with its UUID, boot ID, project key, Root PID, stable stream name, the
observed checkpoint SHA-256 and a follow-up task. The body cannot select
a Host path, model, mount, writer or authority. The digest covers project,
stream key, recorder filename and content. The login namespace checks the
binding and target again. The Root uses the governed background dispatch
path, with the original scope and a fresh read-only child.

Re-read the stream under its interactive lease. Require an idle persistent
read-only record, the selected digest and current bytes, a matching
recorder reference, current binding, available budget and no isolated
workspace to recover. Reject a missing, superseded or unverified selection
before transitioning the record. A held lease blocks the operation. A
failed precondition cannot fall through to implicit creation. Correlate
the Root input result by UUID and the child's eventual result by dispatch
identity. Admission alone conveys neither success nor delivery.

On explicit resume resolve the current project grant with the same exact
root and read-only restriction as New Agent. Check again under the lease.
A recorded cwd, saved mount or older Boot must never supply authority.
A Tool budget wait retains the selected digest and call, so approving
more budget cannot turn the selection into a model prompt.

### Fork from the last verified result

A bound Client writes the same selection as Resume to `/mnt/work/fork`,
with a required `fork_title`. Resume rejects that field. Only the explicit
Root operation reads the selected recorder. It verifies the same bytes
it reads and quotes only the final assistant text. The existing pending
tool call retains the selection during a budget pause. Fork creates a
separate read-only stream and records the source name and digest. It
takes no source lease, copies no approval and does not change the source.
