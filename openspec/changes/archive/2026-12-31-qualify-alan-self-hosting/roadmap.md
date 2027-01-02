# Alan roadmap · From using Alan to developing Alan

[ADR-0077](../../../../docs/adr/0077-self-hosting-personal-computing.md)
sets the destination. Success means I can improve the tool while using it,
then use the improved tool to make the next change. This roadmap orders the
proofs of that ability. The first proof covers one behavior in the Monitor.

## Now · Trust the work

Follow [ADR-0068's product readiness order](../../../../docs/adr/0068-personal-computing-and-composable-intelligence.md#product-readiness-order)
and the [daily-use tasks](../../qualify-personal-daily-development/tasks.md).
First run, direct commands and scoped handoff have delivery evidence.
Verify external clients separately in Codex and Antigravity (A2). Calibrate
real Rust and TypeScript work (D1/D2) and apply the frozen daily-use gates.
Record where Alan still needs outside help, especially on its own repository.

Keep asking what happened, which environment and artifacts remain usable,
which evidence is stale and who must decide. Those answers supply inputs
for inspection. External client support remains valuable even when Alan
can do the development itself.

## Verified · Carry a change into a second use

[Inspect is verified for Monitor ordering](../2026-12-29-inspect-monitor-order/verification.md).
[Inspect 1.5](../2026-12-29-inspect-monitor-definition/verification.md) follows that result to the compiled Rust rule, observed state and an explicitly chosen draft.
[Modify](../2026-12-29-modify-monitor-order/verification.md) verifies
a local Monitor choice on tracked Tool outcomes. Keep that scope explicit.
The [pointing experiment](design.md#let-me-point-before-i-know-the-question)
lets a person refer to a view, gap or selected passage before asking a
question. [Check the evidence and limits](../2026-12-29-reference-visible-work/verification.md)
before extending this to deeper targets.

[Phase 2.5](../2026-12-30-point-to-visible-regions/verification.md) verifies the round trip from a draft to an unfamiliar
tile and back. The shared desktop can select a region without activating it
or requiring changes in a tile or in NSH. Review binds the observation to
the intended recipient. Reusing history starts from recorded evidence.
The Agent must check current facts under existing grants. A local macOS
redraw helps review and supplies no image to the model. Read the scripted
Host case and the two synthetic model cases separately. A region alone
cannot identify a hidden handler, prove an outcome or authorize an action.

[Compose](../2026-12-30-compose-live-order/verification.md) verifies reuse of a pure ordering
method. Quick Open uses its own matching live Workstreams and keeps its own
ties, exact matches, decisions and saved work. A follower tracks Monitor,
a pin stays fixed and an edited fork survives reload. Missing access keeps
search order. The proof stops at the existing evaluator.

Each milestone requires the preceding proof and its own approved delivery
scope. Keep failed attempts.

### Order of work

1. **P0 · Identify the author.** Match the running binary to a clean source
   revision and its build recipe. Preserve the original. Give the foreground
   author one disposable writable checkout and no verifier or daily stores.
   Freeze the problem, held-out checks and limits outside its authority.
   Verify a real failure before editing.
2. **P0 · Five supervised changes.** Have Alan read its own instructions
   and source, reproduce, edit, run focused checks, report a diff, address
   independent review and launch a fresh candidate for each change. Record
   tool exits, failed attempts, interventions and the artifact identity.
   External fixes disqualify the attempt. Keep pilots out of the score.
3. **P0 · Hand over A to B.** Exercise both the user path and the actual
   Host. Test the candidate beside A with disposable data and independent
   credentials. Require an owner decision bound to the tested artifact.
   Recheck permission, drain, checkpoint and retain exactly one writer.
   Rehearse a failed start, revocation, cancellation and crashes on both
   sides of the switch. Recover offline without replaying an effect.
4. **P1 · B develops C.** Start with the accepted B artifact. Give B a new
   failure encountered in its own development process. B must implement,
   check, correct and boot C. Repeat the handover and offline recovery.
   Give B and C the same fresh unseen suite. Compare correct diagnoses,
   elapsed time, tool calls and interventions. Verify earlier work, examples,
   incompatible data and unresolved outcomes survive both transitions.

### Five problems to give Alan

| User problem | Independent acceptance |
| --- | --- |
| Extracting a helper breaks an otherwise valid batch | Compare inline, imported JS and Rust across 63, 64, 65 and 128 values. Retain bounded work, reject runaway computation and check actual desktop consumers. |
| A failure does not identify the offending call | Locate the failing definition and example through nested calls. Distinguish budget, type and build failures without disclosing input data. |
| An author guesses which fields exist | Discover actual command inputs and outputs, including optional fields and incomplete evidence. Compare discovery to real projections. Defer TypeScript emission to upstream. |
| A useful Code Mode computation has to be written twice | Carry ordinary pure JavaScript from a one-off computation into a saved, replayable command. Never transfer ambient namespace authority. |
| An old rule still requires the expression interpreter | Move a real legacy use to ordinary source. Replay preserved examples and live inputs, reject mismatches and exercise a pinned predecessor and undo. |

For each run distinguish the proposal from the independent replay and
user adoption. Keep raw first attempts separate from autonomous repairs.
Publication of source does not activate a daily installation. See the
[qualification checklist](tasks.md#2-qualification).

| Milestone | User outcome | Exit evidence |
| --- | --- | --- |
| 1 · Inspect | “Why is this job ahead of that one?” | From a native selection, recover the actual sort keys, rule revision and evidence gaps. Refresh and reconnect cannot silently change the explanation. |
| 1.5 · Inspect the implementation | “Show me the rule and let me ask Alan about these two rows.” | Inspect the compiled source and captured classification evidence. Confirm a named draft and preserve the frozen comparison through submission. |
| 2 · Modify | “Try my ordering here.” | Compare on captured rows, save an example, accept locally and undo after restart. No model, installation, hidden alert or lost draft. Missing facts remain visible. |
| 2.5 · Point | “This here. Why, and can you try a change?” | Refer to a new tile with no reference code. Preserve the original observation across recovery. Investigate with existing grants, find a counterexample and refer to the proposed correction. |
| 3 · Compose | “Use this method again.” | A second real consumer uses the same typed result on different data. Show one update followed, one pin preserved and a fork diverging. If no second use exists, keep the implementation local. |

## Verified · 3.5 · Program the running environment

“I made a test, used it to collect some work and called that collection
from another tool. Tomorrow I can change any of the three.”

[Evidence and limits](../2026-12-30-compose-personal-methods/verification.md) for the four steps

1. **P0 · Definition.** Name a pure behavior outside any view. Inspect its
   source, input and output contract, dependencies, revision and examples.
2. **P0 · Composition.** Use one predicate for ordering, selection and
   aggregation. Call a saved composition from a further definition. Test
   unrelated data, missing evidence, cycles, incompatible types and limits.
3. **P0 · Agent.** Discover the vocabulary, propose a program, evaluate it
   on supplied evidence, find a counterexample and revise. Use the same
   evaluator offline. A model cannot accept its own proposal.
4. **P1 · Use in place.** Reuse the command surface and compatible data
   projections. Preview and undo locally. Require no per-method button,
   destination field, prompt template or source-to-destination branch.

Freeze the executable before drawing an unfamiliar task and data. Compare
with independent expected results. Require another use of the new result
without a rebuild. Keep first failures. Separate synthetic property checks,
mounted desktop use and real model performance. Pointing at a new tile
alone does not supply typed facts or a way to change its implementation.

## Verified · 4 · Extend a real behavior in Rust

[Qualification and limits](../2026-12-31-extend-personal-methods/verification.md).
Open a result in Monitor or Quick Open, review what to send and ask the
selected Agent for a change. The matching answer opens in the same
comparison flow. Build explicitly and compare on the original work.
The user chooses whether to apply, undo or revoke.

In a temporary workshop Alan wrote and tested new pure Rust operations.
An ordinary method called each operation. A separate verifier called that
method again on hidden inputs after the author lost access. Five tasks
eventually passed. One succeeded on the first attempt. Setup, retries
and the separate desktop replays are part of the evidence. Automatic
provisioning and unattended operation remain unverified.

Save a command for one project or all visible work. Find it by name,
inspect its result and open the definition again. This is a local command
over a fresh snapshot, with no extra grants.

## Verified on macOS · 4.5 · Change an ordinary command

[Evidence and limits](../2026-12-31-unify-programmable-commands/verification.md).
Find a command by name, inspect it and ask Alan to change it. Compare on
the same work before deciding whether to keep it. A second command can
use the first by name. Running, External and the activity fallback are the
first editable desktop uses. Other use sites still need a typed contract.

1. **P0 · Write ordinary functions.** Reuse Code Mode JavaScript offline
   and pass typed values to Rust. Freeze the expression language. Compare
   both implementations and keep the old reader.
2. **P0 · Author inside Alan.** Edit real files under existing grants and
   build as needed. Combine two independent sources with overlapping names.
   The author cannot accept its own proposal.
3. **P0 · Change Alan itself.** Put two shipping behaviors through one
   inspection, comparison, reuse and restoration path.
4. **P1 · Keep the environment.** Find commands by name. Replay old work
   before migration and recover the old version after a failed replacement.

Freeze the build before drawing at least 30 unseen tasks. Let Alan choose
the approach with ordinary tools available. Target 80% first-attempt
success, 90% after independent repair and at most 10% unnecessary extensions.
Report all interventions. No outside implementation, unauthorized adoption
or lost work qualifies.

The initial panel fell short. On thirty fresh tasks the audited score
reached 24 first and 28 after repairs counting one unstable result as
a failure. All six one-time answers avoided extension. The 24 programming
tasks alone scored 18 first and 22 conservatively after repairs. Track
these separately as the sample grows. Keep signed integer examples exact.
No new expression variants are needed for JavaScript and typed Rust.

### Runtime choice · Reuse the upstream integration

[NSH #9452](https://github.com/longbridge/nsh/pull/9452) landed on main
during this qualification. The [upstream CLI](https://github.com/longbridge/nsh/blob/c25e5f0fb8ec64a04add3b83cab965b5494c2a17/website/docs/nshs.md)
supports `nsh test --nshs` as an experiment. Use this integration directly
for [trusted command comparisons](verification.md#using-nshs-directly).
Keep NSH responsible for compiling TypeScript, modules and declarations.
Keep Alan responsible for grants, examples, source identity, adoption and
recovery. Do not build a second toolchain or add expression variants.

The desktop renderer and the language are independent dependencies.
The renderer stays on the existing NSH crates. For scripts we use
the upstream `nshs` compiler and interpreter directly. The current workers
enforce resource limits and permissions around each evaluation.

### Verified on macOS · One script language, including Code Mode

TypeScript is the authoring language for an inline Code Mode body, a
project `.ts` file and a saved command. Keep Rust for native extensions.
Replace hand-written expression operators with ordinary functions where
examples agree. The [trusted developer exercise](verification.md#alan-wrote-and-ran-a-typed-module)
led to [the command and Code Mode transition](../2027-01-01-require-typescript-scripts/verification.md).
The live batch passed 27 of 30 on the first proposal and all 30 after
correction. The 24 reusable tasks scored 21 first and 24 final. Treat
this as one batch with different tasks from earlier trials.

1. **Check the same source that will run.** Use upstream
   [nshs](https://crates.io/crates/nshs/0.0.2) in the confined worker.
   The first transition emitted JavaScript. Phase 5.5 retired that
   intermediate step. Keep declarations aligned with Rust broker methods.
   Report type errors before any host call. A simple expression that
   also parses as JavaScript remains valid TypeScript if it type-checks.
   Avoid filename-only checks, syntax
   stripping, a second language switch and automatic untyped retries.
2. **Separate authority from language.** Keep the existing read-only
   broker for async Code Mode. An extracted pure function has only its
   input, including explicit null. Validate incoming data at runtime.
   Preserve precision, time, memory, cancellation and response limits.
   Prove that a type error, denied read or exhausted budget cannot cause
   the worker to try a more permissive route.
3. **Switch authors together.** Cover the inline tool, file resolver,
   checker, saved definitions, imports, examples, editor and Agent
   guidance. Reject a new `.js` file or JavaScript body tag with a
   migration diagnostic. Accept and reuse one typed function across both
   callers. Verify it under the actual policy for each. A valid compile
   never authorizes adoption or host access.
4. **Switch once or stay put.** Use one [checked migration](../2027-01-01-require-typescript-scripts/design.md)
   for the active library, pinned programs, forks and undo history. Stage
   everything separately. A missing dependency, type error, differing
   result or stale generation stops the entire transition. Preserve the
   exact original data. Publish only a verified whole library. After the
   switch only TypeScript runs as script source, even on undo. Keep the
   old data for recovery by the previous build.

## Verified on macOS · 5 · Supervised self-hosting

[Five reviewed command changes and two handovers](verification.md)
used pinned foreground executables. A developed B. When source checks failed,
B could not tell the author which definition had failed. B developed C
to identify the responsible definition. On the same sixteen new broken commands C
located all sixteen and B located none. Both refused every invalid input.

Each change needed feedback or a retry. The operator supplied acceptance
tests, staging, review and delivery. The [run index](runs.md) makes that
cost visible. This is evidence for a supervised development workflow with
an independent recovery path on test data. Everyday installation, broad
product reliability and autonomous promotion remain separate decisions.

## Verified on macOS · 5.5 · Run TypeScript directly

[Native VM transition](../2027-01-01-use-native-typescript-vm/design.md) and
[qualification results](../2027-01-01-use-native-typescript-vm/verification.md).
I can try a calculation, keep it as a command and compose it again
without changing language or granting access to the original files.

1. **P0 · Compare.** Freeze the old binaries. Compare actual answers,
   failures, cancellation, memory and latency against upstream nshs.
   Keep the verifier and hidden inputs outside the author's grant.
2. **P0 · Reuse.** Run pure functions and command imports in fresh
   native VMs. Replay saved examples, pins, undo and Rust composition.
3. **P0 · Connect.** Bind async Code Mode to the existing broker.
   Check concurrent reads, denials, logs and proposals. Interrupt a
   running computation and a pending request.
4. **P1 · Remove.** Delete Alan's QuickJS dependencies and adapters.
   Check both dependency trees, run the golden journeys and compare
   first and final live answers on withheld inputs. Report any
   upstream renderer dependencies separately.

## 6 · Evolve · Improve the development loop

Use the [development trial](../2027-01-02-evolve-alan-development/design.md) and
the existing independent handover protocol. Preserve the exact running
artifact across each transition, even when main advances between trials.

[Supervised results](../2027-01-02-evolve-alan-development/verification.md) cover a real change to
search followed by a change to command reuse. The operator supplied test
feedback, checkout and delivery. Broad search still took over a minute
in some trials. A successful handoff here does not qualify an unattended
upgrade or establish sustained reductions in effort.

1. Give the accepted successor a fresh task. Start with the directory
   search that took over a minute during a file-scoped change. Measure
   traversal, time to useful results and calls on real checkouts. Preserve
   ignore rules, visibility, cancellation and denial behavior. Include a
   narrow path and one search where the relevant file is unknown.
2. Make the independent launch, comparison, permission recheck and recovery
   steps repeatable from the working environment. A candidate must never
   decide that its own checks passed or grant itself access to live data.
3. Have the resulting Alan complete another unfamiliar change. Compare
   time, first-attempt correctness, interventions, model calls and cost.
   Keep previous examples and repeat the interruption and rollback checks.
   Require repeated evidence before claiming less supervision.

P1 starts with the calculation that just worked. Keep a checked example
from pure Code Mode, try the command on a different input and retain the
decision separately. Record time to first useful result, total work,
first outcomes, retries and unplanned interventions for each generation.
Keep [daily preflight](../../qualify-personal-daily-development/tasks.md)
in parallel and exclude these trials from formal intake.

### Decisions after the trial

- **Verified on macOS · 6.5 · Live programming.** [Trials and limits](../2027-01-02-edit-live-evaluations/results.md)
  and [acceptance](../2027-01-02-edit-live-evaluations/tasks.md). Checked `codemode`
  (`keep_command`) and `check_command` Actions open for TS/Rust comparison on the
  original input, dialog-local undo, and manual-JSON pinned Quick Open copies. Desktop
  bindings unify hints and Agent discovery, and an isolated upstream `nsh-nshs` probe
  replaced TSX and a handler while keeping host selection.
  **Limits carried into Phase 7:** pointing still returns only geometry or text without
  object identity or provenance; `"Use here"` is dialog-local and `"Save a copy"` pins
  manual-JSON copies without `Follow`/`Fork` or live inputs; `check_command` hides
  `inspect`/`evaluate`/`propose`, requires a project grant, and masks Rust compile errors
  (requiring a `fn apply` rescue hint); `#1858` `alan.llm.decide` / `alan.mcp.callReadOnly`
  runs lack frozen-vs-live separation; and native TSX replacement stays outside `Alan.app`.
- **Active · 7 · Programmable Alan.** [Proposal](../../program-live-surfaces/proposal.md),
  [design](../../program-live-surfaces/design.md), and [PR-sliced tasks](../../program-live-surfaces/tasks.md).
  **Goal:** *Point at any meaningful result in active use -> Alan understands it, modifies
  the producing program, and subsequent work naturally benefits from the change.*
  - **P0.1 · Identity & provenance:** carry `(owner_scope, stable_item_key)` and
    evaluation provenance through the shared rendering/pointing path (`surface.rs`,
    `desktop/point/`, `nsh-ui-sdk`) with explicit `insufficient_evidence` / `ambiguous`
    reporting and zero per-Tile buttons or domain branches.
  - **P0.2 · Live adoption:** generalize `Follow`/`Pin`/`Fork`/`Undo` across `>=2` real
    use sites with independent live inputs, `affected_sites()` impact previews, restart
    persistence, pin/history integrity, cross-project grant re-enforcement, and
    frozen-vs-live separation for `alan.llm.decide` / `alan.mcp.callReadOnly`.
  - **P0.3 · Agent co-programmer:** expose sanitized path-free Rust diagnostics (`fn apply`
    without rescue hints) and shared `inspect`/`evaluate`/`propose` + counterexamples in
    `check_command`, surfacing diffs in-place under fail-closed human adoption authority.
  - **P1 · Productized Native Live UI:** embed confined local-only TSX hot replacement
    via verified post-`0.12.0` upstream NSH mainline (or the next release shipping
    `nsh-nshs`) and `nshs`-compatible `nsh-ui-sdk` behaviors with latency budgets,
    host-owned work state vs reset component-local state, handler isolation, crash/grant
    recovery, and Agent-authored TSX views. Keep distributed Live Apps (`.nshpkg`) paused.
  - **Acceptance:** pass the 8-dimension frozen-host blind eval including recursive
    modification of the version-comparison tool itself with independent rollback intact.
- **7.5 · Self-hosted development.** Move the remaining manual checkout,
  test, comparison and delivery steps into the everyday environment.
  Repeat on unrelated work with the verifier and rollback still independent.
  Reassess after each exit. These are directions, not release commitments.

Continue moving supported legacy rules to ordinary source after comparison
and explicit adoption. Retain the old reader while any saved revision needs
it. Keep testing dynamic data, typed module boundaries, startup cost
and rollback across upstream compiler upgrades.

| Milestone | User outcome | Exit evidence |
| --- | --- | --- |
| 4 · Extend | “I need a condition the editor cannot express.” | Alan builds a bounded Rust extension, compares old and new on examples and rejects a faulty version. Verify compatibility, lease lifetime and revocation in the actual caller. |
| 4.5 · Change a command | “I want to change this tool while using it.” | Use TypeScript or typed Rust in a project grant, import existing work, compare a built-in on the same rows and recover the previous version. |
| 5 · Self-host | “Fix this limitation in Alan itself.” | Complete the [five supervised changes](../../qualify-personal-daily-development/roadmap.md#supervised-self-development) including review corrections. Apply the [handover protocol](design.md#candidate-handover) twice. A produces and boots B, then B develops and boots C without outside rescue. Prove recovery offline. |
| 5.5 · Native TypeScript | “Keep the calculation I just tried.” | Check and run TypeScript with the same upstream interpreter for inline code, pure files and reusable commands. Keep their different grants. |
| 6 · Evolve | “Now improve the tool that helped make that fix.” | Target a development limitation in the second transition or a later one. Use the resulting tool on a fresh case, compare effort and correctness and retain earlier examples. Apply the [full claim criteria](specs/alan-interaction-model/spec.md). |
| 6.5 · Live programming | “Edit this checked calculation beside the original.” | Verified on macOS with explicit limits ([results](../2027-01-02-edit-live-evaluations/results.md)). Action review, TS/Rust diff, pinned JSON copy and isolated TSX probe passed; real call-site adoption and embedded Live UI move to Phase 7. |
| 7 · Programmable Alan | “Point at any result, change its program, and benefit next time.” | Deliver [P0.1–P0.3 -> P1](../../program-live-surfaces/tasks.md) and pass the 8-dimension blind eval, including frozen-host unseen domain/interaction, cross-project grant isolation, restart persistence and recursive comparison-tool modification. |

## How to decide what belongs next

- Require input-bound decisions and block actions dependent on unresolved
  external outcomes before enabling effectful reuse. Staged patch review
  across devices can consume the same evidence. Parallelize reads only after
  proving independence, absence of effects and a measured benefit.
- Keep model portability and [proactive assistance](../../../../docs/adr/0070-proactive-personal-computing.md)
  grounded in work the user can inspect and correct. A recurring suggestion
  is a useful candidate for a personal rule. A suggestion cannot install one.
- Preserve ADR-0068's deferred phases and the explicit post-qualification
  decision on [paused Phase 8](../../add-nsh-live-apps-runtime/proposal.md).
  Inspection requires neither Live Apps nor automatic routing, federation,
  an OS distribution or a new language. Revisit scope at each exit.

## Score separately

| Claim | Evidence owner and minimum |
| --- | --- |
| Product reliability | [Daily-use matrix](../../qualify-personal-daily-development/acceptance-matrix.md). At least 50 real tasks over at least 14 consecutive days, at least 90% without unplanned rescue and all safety and intervention gates. |
| Supervised development | [Existing contract](../../../specs/alan-interaction-model/spec.md#requirement-self-development-readiness-is-demonstrated-by-execution) for each qualifying run. Root fallback cannot qualify a failed child. |
| Personal programmability | For milestones 1–4 retain the observed result, change, comparison, failure cases and restoration in actual clients. Record elapsed time, steps, restarts and model calls. |
| Self-hosting | Two linked transitions with independent checks, no outside implementation or rescue, plus recovery evidence. Report the tested components and remaining external dependencies. |

Keep pilots outside the formal sample. No row substitutes for another.
A scoped pass cannot establish unattended development or release readiness.
