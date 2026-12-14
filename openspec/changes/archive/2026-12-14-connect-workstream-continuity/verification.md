# Workstream continuity verification

## macOS arm64, 2026-12-13

### Live history across boots

On macOS arm64, start two isolated CLI Hosts in the same bound project
with distinct runtime directories. Leave the first Root idle after an
explicit command. Prevent the observing Host from updating the default
selector. Inspect the first rollout from the second Host. While the
original writer was live, two further launches previously accepted both
`--resume=<id>` and the default `--resume`. With writer ownership enabled,
the catalog still listed that history with `live: true` and both launches
refused recovery. After clean EOF the same row reported `live: false`.
Explicit selection started a new boot and its Tape included the previous
command. The successful Hosts all reused PID 8 and exited zero.

The engine regression checks that dropping a recorder clone cannot
release the writer lock prematurely. The service test changes ownership
after a successful lookup and checks both ID and exact path. This tests
cooperating Unix binaries, without proving ownership for older binaries.

A scan between creation and the next poll of the recorder previously
acquired a shared lock on the empty file. Check that the first visible
name already has a complete header and excludes that lock. A second
publication to an occupied name must leave the original bytes intact.

### Waiting for a human and for accepted input

An isolated CLI Host with a scripted loopback provider delegated a
read-only background child. The Root was idle while the child waited
for structured input. The Project CLI failed to archive the stream
while its lease was held. After answering the request the owner
checkpointed, released the lease and allowed archival. Foreground
handoff to a caller can still yield a request.

A second race appeared when an attached client submitted a follow-up
to the waiting child. Idle could be visible between the original turn
and the queued input. Require the trailing Machine settlement event,
empty queue and unchanged event length before accepting success.
Revision zero is possible for an executable turn without prior input.

A further engine regression submitted a correlated posture change and
three rejected controls after the first settled turn. Before the fix,
all replies arrived but the wait for a new terminal event timed out.
The test now waits for each receipt and a new trailing `AgentSettled`
before sending the next command. This covers valid controls and
immediate failures. An untouched runtime has no settlement to renew.
All renewed markers still depend on the queue, interaction and idle
checks. The Host does not skip over arbitrary trailing events.

On the local integration branch, seven fresh CLI and aP runs each
produced a completed input and a matching archived dispatch. The
scripted provider received the additional task in each run. These
checks cover input admitted before answering a request. A new write
racing an already settled Process remains outside this evidence.

### Project authority

Use a private home, System Store and runtime directory. Bind two disposable
directories with `alan project bind`. Start `alan host serve --cwd <A>
--no-auto-mount`, submit a command to its concrete Root and close stdin.
After clean shutdown a fresh Host in B with `--resume` refused A's default
selector. Starting in A with that selector recovered the earlier message
and action. No grants were restored by this test.

A local GUI client attached over aP to a fresh Host bound to A. Opening
`/mnt/work/catalog` returned no streams despite an existing stream in B.
Creating and archiving a stream with `alan project streams` changed the
next reads to idle and then archived. After unbinding A the next open
returned `NoAccess`. The client used the existing Namespace preview path.

### Live identity in the project catalog

During the waiting-child exercise, the original supervisor lost the
active row while Process 9 still reported running. The corrected
catalog showed the Host boot, Root 8 and child 9, run ID, action ID
and stream name `review` alongside the Ledger. After answering,
the active list emptied and the persistent stream became idle.
Process lifecycle observation can be unavailable. A missing observation
never establishes liveness from an old Ledger PID.

Run the service `work_catalog` and engine `delegated_child_run` tests.
The first exercises a pending question and competing archive. The
second covers cancellation and foreground handoff. This evidence
covers local discovery only.

### Lease observation on macOS arm64

Run `cargo test --locked --offline -p alan-agent-engine --lib lease` and
`cargo test --locked --offline -p alan-service-manager --lib work_catalog`.
The cross-process case starts a Stateful Cron preparation in a child test
process. Its grant callback is a fixture. An independent live Host reads
`/mnt/work/catalog` and observes the advisory lock held with a Cron hint.
An interactive writer gets contention. Closing the fixture's stdin releases
the lease without a finalization record. The Ledger still says running, the
lock is now available and there is no active Process. Only a fresh interactive
acquisition admits the next writer.

A probe creates no directory or lock file and never publishes a Host PID.
Missing metadata under contention cannot establish the holder. An invalid
lock path produces unknown. Holder kind is a hint because the lock may change
during observation. This does not qualify the scheduler or authorize resume.

## Independent writers and shared discovery

Run the engine library tests filtered by `workstream` and the Alan CLI
library and binary tests. Twelve threads updating distinct names in one
new project retain twelve matching Ledger entries. Corrupt and future
index formats reject a change without advancing the stream file. Holding
a stream lease denies interactive creation and terminal edits to that
stream. A persistent archived name cannot be recycled by omitting the
requested persistence.

The stream lease protects the input record through launch. The project
writer lock covers the short shared index update across different names.
It does not cover model or tool work. The two file replacements remain
individually atomic. After interruption the index can lag a stream, so
launchers still load the individual record under its lease.

## Explicit creation at the Root

The Root pins the canonical project at startup. At admission and again
under the stream lease, match the exact project against active Host
projections. A saved grant reference only constrains the selection.
A parent may change its working directory without changing the project.
The child receives a read-only mount and a namespace cwd. With no
projections and no saved reference, an explicitly unmounted Root can
still start a child with no Host files. Never infer a grant from task text.

- `project_mount_follows_live_exact_grant_without_changing_parent_cwd`
  exercises another cwd, a broader mount, a conflicting reference and
  loss of the active grant.
- `new_agent_can_use_the_last_reserved_tool_attempt` admits a launch
  at 1/1 and verifies the next attempt is refused. Budgeted child batches
  use individual admission so a parallel prefix cannot bypass reservation.
- `new_agent_budget_extension_replays_exact_creation_without_generation`
  exhausts the last Tool attempt, approves the correlated budget request
  and checks that the original create-only call is still governed, with
  no fabricated Tool result and no model turn.

The protocol test `delegation_cannot_choose_a_mount_or_escalate_to_a_writer`
checks that only the typed request becomes a forced follow-up, retaining
the caller UUID. The engine resolves that UUID to a one-off stream name.
The `one_off_tests` regression archives a completed stream before preparing
a create-only request for the same name. The decision under the stream
lease returns `workstream_exists` without calling spawn or changing the
archive. This exercises the check after the initial admission race. It
does not qualify a client submission path.

### Explicit read-only New Agent

A bound primary Root accepts a version 1 document at `/mnt/work/new` through
the local client namespace. The client uses the catalog's boot, project and
Root PID and supplies a fresh UUID, role and task. Submission to the queue
does not prove dispatch or child completion. The child action, run ID and
live Process come from the Root and catalog. Retry retains the original
submission ID. The deterministic one-off name links the Ledger record to the
request without trusting a title or assigning a PID on the client.

With the Root limited to one Tool attempt, the service fixture submitted
the same UUID twice through aP. The independent child completed and was
archived. The Root published one matching input completion. With the
default allowance, an isolated Host also projected the Root's current
read-write project mount as read-only for the child. A relative
`read_file` returned only the selected project's marker.

Run the `work_catalog` tests above, including stale boot, project and Root,
extra authority, duplicate requests and the exact completion event. A second
exercise used a fresh CLI Host, a separate desktop aP client and a local
scripted model in an isolated home. The wrong boot was refused. Two writes
with one UUID created one read-only child. Only the child called the model.
A second CLI process could not archive the child while it waited for an
answer. Answering request r0 let the child finish and archive. Repeating the
same request left the catalog unchanged. Host EOF exited zero.

This covers explicit one-off creation. It does not establish promotion,
cross-boot resume, fork or live provider behavior.

### Creation retry on another boot

After the first one-off Agent finished, a second CLI Host opened the same
bound project in a distinct runtime directory. The desktop client sent the
same UUID with the second boot and Root. The write reached the queue, then
the second Root emitted a failed `input_completed` for exactly that UUID.
Both catalogs retained the original archived record and rollout reference.
Neither gained an active child. Both Hosts exited zero on EOF.

A separate engine regression exercises the later race directly. A create-only
dispatch reaches launch preparation after another writer has archived the
name. The interactive lease protects the record read. Preparation returns
`workstream_exists` without invoking the spawn callback or changing the
archive. Reproduce with `cargo test --locked --offline -p alan-agent-engine
--lib one_off_tests`.

### Creating and revisiting an Agent on the desktop

A freshly launched macOS arm64 development shell used a private Home,
a bound project, a managed Host without automatic mounts and a scripted
model endpoint. Select New Agent in Quick Open, enter a name and first task,
and choose Create Agent. The Root stayed focused and did not call the
model. Only the child reached the endpoint. Quick Open exposed both the
waiting decision and the child. Selecting the Agent opened a second tile
with one pending request. A separate aP client answered the same request
and the next child turn contained that answer. Returning to the original
tile left the one-off stream archived with read-only access.

Two runs exercised Quit at different points. Immediately after switching
back, incomplete activity evidence produced a confirmation. After fresh
observations the dock showed zero running and zero awaiting input. Quit
exited without confirmation. Both managed Hosts stopped. This checks the
native creation form and focus flow. The answer used aP directly and the
fixture does not qualify a hosted model.

The GUI regression `lost_creation_ack_reopens_the_original_request_until_admission`
injects an I/O failure after the New Agent write. Reopening restores the
matching task and UUID. A different Root or edited task cannot inherit it.
Submitting rechecks outstanding writes even if the form opened before the
project was ready. Queue admission retires the retry while retaining the
normal pending input hint.

When the catalog changed during attachment, the rejected child retained
seven extra AgentFS backing references in the regression fixture. Close
the entire staged watcher set, including the Process output tail, before
returning. The original watchers remain usable and the child reference
count returns to its pre-switch value.

### Attached terminal and a live job

On macOS arm64 with the same scripted model, the desktop client wrote
a New Agent request to a fresh CLI Host. A real `alan attach` terminal used the same boot ID
and `/streams` displayed the actual Workstream name, child PID and interactive
lease hint. The earlier PID-only fallback could not supply a usable name.
`/focus <name>` reached the waiting child. After an independent answer and
automatic archive, retrying creation left the catalog unchanged. Returning
with `/root` worked and a second focus of the stale name was refused.
The terminal and Host both exited zero.

An attached terminal reads `/mnt/work/unread` on demand. Only the count,
project and boot are exposed. A mismatched count cannot be displayed as
zero or attributed to another project. The terminal does not advertise
store edits without a local workstream control handler. The foreground
handler refuses to follow a replacement project at the same path.

Regression coverage lives in the `work_catalog` service tests, the
`alan-terminal-ui` library and `pty_e2e_workstreams` suite, and the CLI
`foreground_workstream` test. The scripted run covers a live wait in one
boot. It does not qualify restoration after a crash or resumption of a
scheduled job.

### Dispatch linkage through settlement

The service regression `dispatch_is_addressable_only_while_registered_in_this_boot`
first failed when the child disappeared and the catalog retained only the
Ledger. It now matches the previous active dispatch by Root, child PID,
action, child run and name. The receipt has a terminal timestamp and the
same opaque rollout reference as the idle Ledger.

A separate isolated CLI Host with a scripted child confirmed the archived
one-off case. The completed child appeared only in `recent` and the Root
action result reported the same run. One repetition also showed a queued
FollowUp being cancelled at the initial turn boundary. The completed
dispatch is therefore insufficient evidence of individual input success.

### Direct input during a child decision

On macOS arm64, create a one-off researcher on a fresh isolated Host using
the scripted local model above. Leave its structured request pending. Send
`check docs only` via the standalone GUI example `live_smoke` with that
runtime directory, boot and child path. Observe the child FollowUp queue
and empty Root queue. Answer the exact child request in another client.
Check the subsequent model input and the original submission ID.

Reopening the events file after settlement lost the receipt with NotFound
when the child exited. Holding the descriptor before submission returned
the matching completed event in two fresh boots. Both senders and Hosts
exited zero. This exercises the example client and AgentFS. It does not
qualify the desktop composer, external providers or file delivery.

The desktop worker opens a child event observer before writing. It
withholds the write and returns the draft if that subscription fails.
The observer belongs to the Boot even after focus changes. The desktop
retains the latest 128 child results in memory, indexed by Boot, Agent
and input ID. The originating tile shows these even after child exit.
Detach drops that Boot's results. Reproduce
with the standalone GUI tests for a missing child stream, a late child
completion in another Boot and a split completion record. The smoke
client and worker share the same decoder. An interrupted observation
cannot establish a terminal outcome.

### Recorder identity across reused PIDs

Run the protocol library tests, the engine library tests filtered by
`workstream` and the service manager library tests filtered by
`work_catalog`. A temporary store supplies the recorder for a persistent
child. The unrecorded child has no rollout reference. Fixtures also cover
duplicate UUIDs, mismatched headers and a cancelled attempt after a
previous checkpoint.

On macOS arm64, pause a scripted child in an isolated CLI Host. Add a
synthetic rollout with the same Process path, a separate UUID and a later
timestamp to that temporary store. Send direct input, answer the request
and compare the resulting Ledger reference with both project-scoped
references. Before the fix the later file won. After the fix only the
child's own recorder matched. The action completed and the Host exited
zero. This tests a colliding file alongside a live recorder. It does not
exercise restoration from the checkpoint.

### Persistent child continuation

On macOS arm64, use a temporary home, bound project and localhost fixture
provider with no automatic Host mount. Ask Root to dispatch persistent
read-only work. The first child returned a distinctive note and went idle.
Append one line to its private test recorder and ask Root for the same
stream. The tool result carried `checkpoint_unavailable`, the catalog row
was unchanged and the provider received no child request. Restore the exact
bytes and repeat explicitly. A different Process and child run saw the
original note and new task together. The catalog retained both terminal
dispatches and selected a new checkpoint. The Host exited zero.

The engine library filter `workstream` covers the dispatch refusal,
project, name, filename, missing storage and legacy evidence cases, plus
symlink replacement on Unix. This exercise used a live Root in one boot.
It does not qualify restoration of approvals, external effects or Cron
compaction.

### Keep a completed child

Run the service manager library tests filtered by `work_catalog`. A project
Root receives a read-only request via aP. The test answers the child,
waits for its archived one-off receipt, rejects a request from the Agent
namespace and exercises stale selectors before naming the work. Replacing
the checkpoint bytes leaves the archived record untouched. Restoring them
allows a fresh promotion request to succeed.

A fresh macOS arm64 CLI Host and a separate desktop client using the same
local scripted child also exercised `/mnt/work/promote`. A mismatched run ID
produced a failed Root input and left the catalog unchanged. With the
original run ID the Root confirmed the request. Repeating the same request
kept one idle persistent record with the requested title, original stable
key, scope, checkpoint, rollout reference and read-only mode. There was no
active Process or additional dispatch and the Host exited zero.

In a fresh isolated Alan Dev process on macOS arm64, create the researcher
from Quick Open. Switch to its live request, answer through the attached
client and switch back to the original Root tile. The native action row
showed the child's historical PID and completed status. Activate `Keep…`,
edit the prefilled name and choose `Keep work`. The updated receipt showed
the new title and `Kept`. An independent catalog read observed that title
on one idle persistent record with one terminal dispatch and no active
child. Quit stopped the managed Host and exited zero. The test did not
exercise promotion from old history or a different boot.

Repeat the two-Host check and compare each live `/mnt/work/catalog`
Root with its own `/agent/history/catalog`. Both Roots reported PID 8
and distinct boot and recorder IDs. Each Root recorder matched its own
current history ID. The resumed Root used a third recorder. A desktop
harness with three attached boots and reused PIDs resolved the selected
recording only in its project. A second matching owner or a stale
observation disabled that match. The harness covers selection logic.
The CLI exercise covers the aP projections independently.

### Continuing kept work after a Host restart

On macOS arm64, a desktop aP client created a background researcher in an
isolated bound project. A local scripted provider requested input, then
returned a distinctive review note. Answer the request, keep the completed
one-off as Design review, shut down the Host and start a fresh Host without
Root recovery in the same project. Its Ledger retained the work and its
live and recent dispatch lists were empty.

An incorrect revision submitted to `/mnt/work/resume` produced a failed
Root input with unchanged work and no generation. Two submissions of the
same valid request ID produced one new child dispatch. The provider saw
the original review note and the follow-up in the same request. The
persistent stream returned to idle with the same name, scope, title and
read-only mode and a new checkpoint. Submitting the former revision under
another request ID then failed without another model call. Both Hosts
exited zero. This exercises cooperating local writers and a scripted
provider, with no external publication or writable workspace.

On 2026-12-14 repeat with the bound directory mounted at both launches.
Replace the contents of `marker.txt` after shutdown. The resumed child
used `read_file` with a relative path and returned the second marker
from `/mnt/project-request-1/marker.txt` alongside the prior transcript.
Duplicate submission still yielded one new dispatch. The service test
also alters checkpoint bytes before promotion, verifies refusal and an
unchanged Ledger, then restores the exact bytes before the valid request.

### Fork during an active resume

Two isolated macOS arm64 CLI Hosts and a scripted loopback provider
exercised Keep, restart and Resume. With the resumed child blocked,
the Client submitted the same Fork operation twice. The original lease
remained held. One independent read-only child saw the prior result,
read the current project marker and received no prior tool request.
The two idle records had distinct recorder references and the fork linked
to the selected digest. A mismatched operation and stale digest were
refused in the service test. This does not qualify a writable fork.

### Desktop focus, Resume and Fork

On 2026-12-14, two fresh launches of the macOS arm64 Alan Dev test
executable used isolated homes, a bound project and a scripted loopback
provider. Native window actions filled New Agent, selected the waiting
child via Quick Open, returned to the original tile after an aP answer,
and kept the completed review as “researcher docs”. The test used the
NSH control surface for selection and native input for confirmation.
It checked the catalog and provider messages independently of the UI.

- Resume delivered the prior note and a new instruction to a different
  child PID. One persistent stream retained its name and returned to idle.
- Fork delivered the quoted note once without the earlier tool request.
  The original remained available alongside an independent idle stream
  named “Alternative” with a link to the original.
- Both applications exited cleanly and the managed Hosts stopped.

After the SDK 0.13 update both runs passed again. The standalone GUI
passed 156 library tests, the live_smoke example
test, Clippy and nsh check. The harness rejected a changed checkpoint
and disambiguated identical names across boots. The existing Tape and
Composer tests also covered the explicit command marker, draft isolation,
stale focus and matching rollback receipts. These runs do not establish
remote delivery, recovery after a missed owner event or visual fidelity.

### Closure checks on macOS arm64, 2026-12-14

The following exercise used the existing Machine journal, project file owner
and explicit human reconciliation. No additional delivery queue is needed.

1. Bind a temporary project. Submit a Root task to write one review request
   to `review.txt` for revision A, accept only approval for that revision,
   and wait. Limit the task to one write, no retry and no publication.
   Use a loopback model to request `write_file` and `request_user_input`.
   The journal contained the task and target before the effect. Check the
   same effect ID in the initial unknown record and the applied receipt.
   The Machine flushes the first record before the file operation.
2. Attach Alan Dev to that Host. Choose Del, check the tile is gone and
   exit the attached client. The Host remained paused on the original
   submission (379b71c6) with two provider requests before and after close.
3. Stop the Host, replace the file with revision B and restart with
   `host serve --resume`. The boot changed. The journal retained the earlier
   request and effect (ef-5e329e93). The new invocation was idle and had
   made no further provider call. An old interaction ID is not authority.
4. Explicitly submit the owner's late answer for A only. Read the file.
   An attempted conditional edit of the exact original text failed with
   exit code 1. A second read returned B, still awaiting review. The turn
   completed, but the file owner did not confirm A on B. There was just
   one original write identity. Both Hosts exited zero.

The loopback model chose the calls. The real file owner enforced the
precondition. This exercises a local delivery and manual restart path.
It neither publishes remotely nor starts a background review watcher.

The engine library filters `workstream_handoff completed_or_legacy_recovery
durable_pending_input_recovery tool_effect_lifecycle` passed 16 tests.
The mounted RouteFS fixture exercised Root resolution for two sibling
streams, the return receipt, audit log, two-hop limit, dead letters and
target-owned grants. It checks the coordinator API, without claiming
automatic routing of arbitrary child text. An interrupted journal with
an unknown outcome retained the warning and spawned no repeated action.
A later acknowledged result superseded the unknown record.

For command recovery, pair the GUI Tape/draft checks above with two
fresh CLI Hosts. Submit `!pwd`, restart with the selected history, confirm
an empty input queue and event stream, then explicitly submit `!pwd -P`.
The submissions had distinct IDs (2decf63b and 78c7015c). Neither invoked
the model. The scoped rollback and file checks are also recorded in
[workbench verification](../2026-12-13-refine-alan-gui-workbench-ux/verification.md).

### Final implementation

[Resume](https://github.com/thinksmart-systems/alan/pull/1330),
[Fork](https://github.com/thinksmart-systems/alan/pull/1336) and
[desktop continuation](https://github.com/thinksmart-systems/alan/pull/1337)
merged at cf155897, b93ac6a5 and 9325e38e. The final implementation head
c8b43732 passed the repository quality gate, strict OpenSpec checks and
the macOS GUI job. Review reported no findings or unresolved threads.
