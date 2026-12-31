# Design · From an observed result to a successor build

The [decision](../../../../docs/adr/0077-self-hosting-personal-computing.md)
describes the user experience. This design proposes experiments against
the implementation at `a30737c93`. Names below describe data relationships,
without defining a wire format, new service or storage location.

## Let me point before I know the question

A person should be able to point at something, say “this again”, and
continue working. The person should not need to understand which command,
definition or group of objects to inspect first. The Agent can work that out.
The host must preserve what “this” referred to.

Consider pointing at a row and saying “keep this above the rest until I hear
back”. Alan could inspect the current ordering, discover the relevant tracked
effect, ask whether the intended scope is this job or all similar cases, and
show the change on the captured rows. A missing receipt leaves the question
open. A missing editing operation gives Alan a development task. Neither case
justifies pretending that a new preference has taken effect.

The same gesture should work over a gap between tiles. “Make this tighter”
needs the containing layout, its measured spacing and its source, even when
there is no AgentFS object under the pointer. A selected sentence in a file
could instead lead to a proposed test. None of these questions belongs in a
list of prompts compiled into a tile.

### Experiment before standardizing

1. Use the existing composer. Let a user pick from the work surface or refer
   to the keyboard selection. In a one-shot picker show the prospective
   target and allow widening to its parent or narrowing to a child. Escape
   cancels. Pointing at Approve must never approve. Keep normal clicks and
   text selection unchanged. A modifier can accelerate the same interaction
   once keyboard, pointer and assistive use agree.
2. Derive the smallest useful reference from the rendered selection,
   accessibility role, containing tile and build. Reuse existing object
   identities and source locations where present. When nothing is named,
   offer the enclosing region with a user-reviewed crop or description.
   Never send an entire window by default. A transient UI node ID or a new
   row at yesterday’s coordinates cannot establish identity.
3. Show an editable reference in the draft, its destination and exactly what
   leaves the device. Let the user include a second target without forcing
   a comparison. The Agent may follow authorized references, read the
   implementation and look for recordings of the relevant evaluation.
   A reference grants no access. Distinguish what was captured from what is
   true now and what the Agent infers. Ask for missing evidence only when
   the answer depends on it. Do not reconstruct a past decision from live
   data or run the target action to find out what it does.
4. Return a proposal to the same work. Use the owner's preview, examples,
   admission and undo where available. The Agent can propose a Rust change
   where necessary. Keep the ordinary local controls usable offline.

Today [file ranges](../../../../apps/alan-gui/src/desktop/namespace/reference.rs)
and [Monitor selections](../../../../apps/alan-gui/src/desktop/island/order/reference.rs)
already reach the same draft through different paths. A file reference can
name mutable content. A Monitor attachment carries frozen values for selected
rows only. Neither supplies arbitrary historical screen state.

Before adopting a global shortcut, test the same picker on both surfaces
and on a previously uninstrumented layout gap. Give the Agent a question the
tile author never anticipated. Measure how often the first selection is
right, whether the answer cites the actual version, which private facts
leave the device, and whether a proposal survives refresh without a wrong
write. Repeat with access revoked and the target replaced. Adding a third
tile should require no new question menu, prompt template or gesture.
An owner may still need to record facts that cannot be recovered later.

## One result, two rows

In the native [Monitor](../../../../apps/alan-gui/src/desktop/agents_monitor.rs),
capture the comparison at the point that orders entries. For two running
jobs with equal pending counts, “Export” on instance Alpha precedes “Publish”
on Beta. Show the keys actually compared in order — state rank, descending
pending count, instance label and Agent path. Point to the first difference,
the build and the source. Retain the row identities across reordering.
Compare the explanation with the rendered order including ties, changed
state, equal PIDs on different boots and a disappearing row.

Start without a rule language. Ask to put Publish first because an external
operation has an unknown outcome. `AgentEntry` lacks this fact.
[Observation](../../../../crates/agent-protocol/src/continuity.rs) covers one
Process at one observation. Neither its counters nor formatted summaries
identify the outcome of every operation. **Stop at this gap in Inspect.**

For Modify, require an authorized owner to identify the operation, revision,
outcome and coverage. Treat these cases separately.

| Evidence at capture | Personal order | What stays true |
| --- | --- | --- |
| Publish has an explicitly unresolved external outcome | Promote it within the personal view | No new request, retry or change to Agent state |
| Both outcomes confirmed | Retain the built-in order | An unsuccessful operation remains unsuccessful |
| Evidence unavailable, stale or denied | Show the gap and preserve baseline for the comparison | Absence cannot establish success or uncertainty |

Use a single stable partition of the captured list when coverage is complete.
With incomplete coverage leave the list unchanged. Avoid pairwise exceptions
that could make the ordering inconsistent. Preserve decision alerts, selection,
viewport and drafts. Test with the model disconnected. Measure time from
selection to first visible diff and from edit to updated result separately.

## Binding and evaluation

- Resolve for one consumer and use. Try a view draft first, then explicit
  work, project, personal and built-in choices where applicable. A mixed
  project view cannot borrow a row's project scope for the entire list.
  Report the winning scope and shadowed choices. Only absence inherits.
  A missing pin, conflict, cycle or incompatible format stops that candidate.
- Freeze the resolved graph, evaluator build, ordered input identities and
  coverage for a comparison. Enforce size and time bounds. Pure evaluation
  gets captured values only. Even opening an [aP clone file](../../../specs/plan9-kernel-substrate/spec.md)
  allocates resources. Running a new service or model needs separate admission.
- A draft records its base. Save a revision without activating it. Change
  a binding only if the observed base and binding still match. On conflict
  compare again. Undo restores the previous selection under the same check.
  Revocation still interrupts work. Pins need explicit retention beyond a
  [live package reference](../../../specs/package-management-contract/spec.md#requirement-package-references-are-immutable-process-authority).
- Keep minimal examples by consent. Export definitions separately from
  examples and local bindings. Resolve dependencies afresh at import. Verify
  that a recipient without the original project cannot read it or act on it.
- Before any future effect, revalidate exact inputs as part of the owner's
  commit or refuse. A [request token](../../../../crates/agentfs/src/request_control.rs)
  alone cannot witness file bytes. The [source-owner check](../../../../crates/agent-engine/src/runtime/transition/owner_work.rs)
  and [artifact checks](../../../../crates/service-manager/src/agent_runtime/artifacts.rs)
  illustrate narrower checks. Test a same-path edit, revoked grant and lost
  reply. Block dependent writes while allowing independent work.

## Candidate handover

1. **Prepare.** Map running A to exact source. Freeze examples, expected
   behavior, protected paths, checks, budget and rollback conditions outside
   the author's reach. A gets an isolated checkout and scoped build access.
   Capture the initial failure before editing. Stop if provenance is missing.
2. **Build.** Through real Alan tools, edit, test and correct failures. Keep
   the diff and build recipe including toolchain, dependency lock and flags.
   An independent verifier reads the fixed candidate, builds in a separate
   writable area and checks the artifact actually launched. Confine build
   scripts and tests too. Record external help, first outcomes and retries.
3. **Boot beside A.** Use a distinct isolated test environment with separate
   identity, endpoints, stores, credentials and disposable data copies.
   A runtime directory alone can still share product stores. Verify failed
   startup, migration and cancellation before any handover. Exercise the
   affected native client and actual Host. Keep A available throughout.
4. **Hand over.** On explicit acceptance, drain or checkpoint at an owner
   boundary, retain a compatible snapshot and release the sole writer before
   switching. Verify the new boot and artifact, recheck grants and reconcile
   receipts before allowing writes. Never let two Hosts own the live data.
5. **Recover.** Inject a crash before and after switching. An independent
   offline launcher selects the last working build and compatible state.
   Preserve newer work and failure evidence. Isolate incompatible data
   read-only until reconciled. Never overwrite it with an old snapshot,
   silently drop a rule, repeat an effect or reuse an earlier approval.
6. **Repeat from B.** Prove the executing artifact is the accepted B. Give
   it a new failing example in its own development workflow. Repeat through
   C and use C on fresh work. For a reporting improvement, give B and C the
   same unseen failing suite. Compare time and steps to identify the failing
   example, check the diagnosis against the verifier and confirm both builds
   still reject the broken rule. Report any outside repair.
