# ADR-0077 · Alan as its own development environment

Accepted direction, 2026-12-28. This sets the product North Star and extends
[ADR-0068](0068-personal-computing-and-composable-intelligence.md#delivery-map).
Its delivery order and the current OpenSpec contracts remain in force.
The [roadmap](../../openspec/changes/archive/2026-12-31-qualify-alan-self-hosting/roadmap.md)
links the [development trial](../../openspec/changes/archive/2027-01-02-evolve-alan-development/design.md)
and the separate daily-use qualification.

## North Star

**Alan is a self-hosting, malleable personal computing environment.**

**Alan should be the best place to develop Alan itself.**

I can point at a result, find the program that produced it, change it with
my work still in front of me, and keep or undo the change. When I reach the
limits of that program, I can use Alan to change Alan itself. The version I
build can carry on developing its successor without another coding agent.

Two questions belong together. *What happened to the work I left yesterday,
what remains available and valid, and what needs my decision?* And *why did
Alan do it this way, and how do I change what happens next time?* The same
evidence should answer both. My work, tools and decisions survive a change
of model, device or program version within the access I choose.

A personal computer can grow with its owner. Today I can decide which tools
to install. I want a say in what those tools become. A small frustration in
the middle of real work should be enough to begin. I should be able to say
“these two jobs are in the wrong order” long before I know how to write a
comparator. Over years of use, those decisions can become my own working
environment, with a history I can understand, share selectively and revise.

## Why the namespace needs a return path

[ADR-0027](0027-north-star-capability-map.md) made two connected claims.

> one namespace = runtime = UI = plugin API
>
> Using = reprogramming

Plan 9 gives us a way to address and compose the parts of a computer.
Emacs and Lisp machines invite us to ask a further question. Can I work
on the program deciding what happens here, from right here?

The namespace gives a person, a program and an Agent a common way to reach
a resource. Reading a row in a view still tells me very little about which
code put it first. Editing a preference gives me only the choices its author
anticipated. Handing a screenshot to a coding agent loses the actual inputs.

Keep the short feedback loop of Emacs and Lisp machines. Make the running
environment a place to inspect, evaluate and revise its own behavior. In Alan
the unit of continuity is the work and its history. A Rust process may exit
and a new one may take over. A live heap, a particular language and an
always-connected model are unnecessary for this experience.

Consider the questions a user can already begin to ask.

| I can see or use… | I want to reach and change… |
| --- | --- |
| An Agent's action on its tape | The operation that chose the next step and the evidence it considered |
| A recalled memory | The selection and ranking that brought it into this context |
| A Monitor row | The rule that directed my attention to it |
| An installed tool | The implementation behind this invocation, starting with a private fork |
| A program Alan wrote for me | The binding that makes it part of my daily work |

## Two loops

The first loop gets work done. I give Alan a task, the Agent uses tools in
its environment, and I get a result with evidence. The second loop changes
how the next task will be done. I notice friction, inspect the responsible
program, try a change with Alan, compare outcomes and decide what to keep.
I then carry on with the original task.

The second loop can act on any step of the first, including how the Agent
uses a model. It can also act on itself. If comparing two revisions is
painful, the next program I ask Alan to improve can be the comparison tool.
A computer that builds itself can still be rigid in use. A wonderfully
editable tool can still leave its owner stranded at the limits of its
extension language. We want **both** everyday malleability and self-hosting.

## Decision

For behavior we make programmable, design the path back from an actual
result at the same time as the path forward to produce it.

```text
selected result → evaluation → resolved binding → definition at revision
                     ↓                                  ↓
              observed inputs → example + expectation → draft
                                     ↓                   ↓
                              compare on same inputs ← evaluate
                                     ↓
                      discard · keep locally · bind elsewhere · fork
```

### Five concepts and their owners

These are questions for each owner to answer. Start with local data and
functions. Extract a shared representation only after two production callers
need the same semantics.

The consumer owns the binding and the selection. The program's authoring
tool owns its source, revisions and chosen examples. The executing service
owns the facts about a run. For the Monitor, the GUI can explain its own
sort while AgentFS supplies Process observations and the effect owner
attests to an external result. A GUI edit cannot change either fact.
Where a behavior crosses a component boundary, expose it through ordinary
files and aP so people and Agents can use the same operations under their
respective grants.

| Concept | Question | Information kept by the owner |
| --- | --- | --- |
| **Definition** | What can I change? | A named behavior with input and output types, possible effects, dependencies, examples and an implementation. Built-ins identify the build and source symbol. Editable definitions expose source in their owner's format. |
| **Binding** | Why here? | A consumer chooses a definition for a particular use and scope. Show inheritance, overrides, whether it follows updates or pins a revision, and affected consumers before changing it. |
| **Evaluation** | What happened this time? | The executing owner relates an output or failure to the selected binding, resolved revisions including the evaluator, actual input versions, observed coverage and relevant receipts. |
| **Example** | What should happen? | The user or independent verifier selects minimal inputs, expected differences and invariants. Record who supplied the expectation. A recorded result alone cannot define correctness. |
| **Revision** | What changed? | Immutable content identity, parent or fork origin, format version and required dependencies. Retain source and examples needed by pins and recovery, subject to explicit retention and deletion choices. |

A reference connects these records to existing objects. Its owner resolves
it in scope. Use boot and PID for a live Process, project and work identity
for durable work, and an exact revision for a historical input. Reopening a
path today is a new observation. If the original is unavailable, retain that
gap. A reference conveys no access. Avoid copying private inputs into logs.

A behavior definition can be one rule inside an Agent Definition. A binding
may select a package export or use a Connection. An evaluation can be a
deterministic sort or include [typed Machine operations](0055-agent-machine-composes-typed-capabilities.md).
Preserve these existing distinctions. For model operations expose observable
inputs, effective model, costs when known and outcomes. Repeating a model
call is a new, budgeted observation with potentially different results.

### From personal use to a program

1. **Inspect in context.** Follow the selection to the evaluation and its
   inputs. Show the deciding condition, origin and available edit boundary.
   Built-in Rust should be inspectable even before it is locally replaceable.
2. **Try a change.** Evaluate a draft against the same frozen facts. Keep the
   original result, focus and unsent work. Let the user select a difference
   as a regression example. Recompute on live inputs only by explicit choice.
3. **Keep a method.** Name the parameters, fixed values, dependencies, human
   decisions and effect boundaries. Try a different input. Keeping a receipt,
   remembering a preference and saving an executable method are distinct acts.
4. **Compose.** Feed a typed result into another use. Following, pinning and
   forking give the user control of future changes. A fork starts independent
   history with a known origin. Undo changes future selection, never history.
5. **Change the means of change.** The inspector, editor, evaluator, tests and
   build tools are themselves eligible subjects of a subsequent development
   task. Keep independent checks and a working recovery path outside the
   candidate being evaluated.

### A change that starts with two rows

“I want to see work with an unknown external outcome first.” Today the
[Monitor](../../apps/alan-gui/src/desktop/agents_monitor.rs) calls
`AgentState::priority_rank` in compiled Rust. It knows about pending
requests. It cannot infer that an external operation lacks a confirmed
outcome from that count. The first useful answer may be “I don't have
that evidence for this row.”

Once the responsible service supplies that fact, select two real rows.
Mark the desired order and keep all decision alerts visible. Alan can
propose a rule in the language of those facts. See the exact difference
on yesterday's rows before changing today's view. Keep the pair as an
executable example, then try tomorrow's work. The distance from noticing
a problem to seeing the first change should be seconds for a local rule,
without setting up a project, rebuilding Alan or leaving the view.

A morning summary could follow my rule. A particular project could pin
yesterday's revision. Another could keep the default. From any of them I
should be able to ask why that version applies. The relationships could
be exposed as ordinary files under the owner's existing namespace.

```text
attention/
  definition     source     inputs
  examples/      revisions/ bindings/
```

This illustrates what should be reachable, without reserving paths.
Think of describing a function, finding its source and evaluating an edit.
An LLM lets me start with a natural-language correction and two examples.
It can propose a generalization and find counterexamples. I decide whether
the examples express my intent. The resulting pure rule runs without it.
Over time the examples become a personal regression suite.

### Keep Rust and vary the replacement boundary

The personal environment changes at evaluation time. Replaceable programs
change at invocation boundaries. The Rust foundation changes at a controlled
restart. Move a behavior to the least disruptive boundary that can express
it and preserve its owner's guarantees.

| Change | Candidate and comparison | When it takes effect |
| --- | --- | --- |
| Personal ordering, filters or command bindings | The existing Rust owner interprets bounded editable data. Compare locally without installation, network or inference. | Next evaluation in the selected scope. |
| New algorithm or service beyond the existing vocabulary | Build a Rust command, or a separate Process with a FileServer where an independent lifetime is needed. Compare through the existing aP boundary under explicit grants. | New invocations select the accepted implementation. Running work retains its admitted dependencies. |
| Evaluator embedded in Alan, Agent Machine, Host, GUI or Kernel | Build and boot a complete isolated candidate. Exercise compatibility, failure and recovery. | Explicit handover at a recoverable boundary with a known working predecessor. |

This gives up arbitrary in-process replacement and requires deliberate
interfaces and migration tests. It keeps a one-condition edit cheap and
leaves a route beyond any fixed set of options. Consider Wasm for a measured
pure computation need. Defer a universal language, plugin ABI and shared
object registry. Kernel lifecycle, aP and AgentFS ownership stay intact.

[ADR-0067](0067-plan9-fileserver-containers-and-nsh-live-apps.md) gives
programs a file-service boundary. Quartermaster already demonstrates
[coexisting package revisions](../../crates/service-manager/src/package/tests/concurrency.rs).
An existing Process can keep the old revision while a new one resolves the
upgrade. A lease that ends with the Process cannot preserve a personal pin
forever. Rollout, checkpoints, action receipts and artifact goals provide
evidence to select examples from. They still need explicit expectations.

### What the offline experiment taught us

A design experiment used simulated Monitor rows and three precompiled Rust
Wasm evaluators. The first supported combinations of conditions, the second
added negation, and a faulty one confused an unknown outcome with a pending
decision. Comparing selected rules across all 32 combinations of five boolean
facts exposed the fault. Retaining a rule with negation also exposed why an
older evaluator could be unsafe to restore even when its binary still runs.

That experiment made the rule and its evaluator independently replaceable.
It established neither general equivalence nor native Alan integration.
It did not build a successor. Carry the examples and failure cases forward
without committing the product to the prototype's execution technology.

### Authority and continuity

- Separate editing, accepting a revision, selecting it, distributing it and
  authorizing its effects. A trusted definition can receive untrusted data.
  Changing the program never changes the user's grants or its own budget.
- Run pure comparisons on captured data. Preview effects as proposals. The
  original owner checks current authority and exact inputs at execution.
  A changed input invalidates the old decision. An unknown external outcome
  blocks replay and dependent actions until reconciled.
- Keep execution evidence with its owner and personal definitions in explicitly
  chosen scope. [Quartermaster](0074-unified-quartermaster-package-model-app-and-signed-distribution.md)
  handles packaged distribution. [App replication](0075-app-owned-replication.md)
  may move selected data. Distribution alone conveys no approval or activation.
- Preserve [human control](0071-revocable-agent-delegation.md), including
  cancellation and revocation. The author cannot redefine the acceptance
  criteria of the run that judges it, authorize its promotion or remove the
  last independent way to start a working system.

## How Alan learns to develop Alan

Suppose my rule needs a condition the evaluator cannot express. I should
be able to ask the Alan I am using, version A, to add it. This is the target
experience, with six independently observable steps.

1. **Inspect.** A traces the running behavior to the exact source and inputs.
2. **Modify.** I try a different rule where the work is visible and keep
   the failing case that reveals the limitation.
3. **Compose.** I reuse the method elsewhere. Both uses now give us examples
   of behavior that an extension must preserve.
4. **Extend.** Alan implements a Rust candidate in isolation, builds it and
   compares it against the examples. Reject a faulty evaluator. Verify old
   definitions still work and test rollback with newly saved syntax.
5. **Self-host.** For a change to Alan itself, A inspects its repository,
   makes the patch, adds tests, builds B, launches it in isolation, verifies
   real behavior and fixes review findings while A remains usable. I choose
   whether to switch. Test self-hosting across two transitions. The running
   B must in turn develop and boot C without outside implementation or rescue.
6. **Evolve.** Make that second change improve development itself. “It took
   too long to find which example failed. Fix that for next time.” Have B
   improve regression reporting. Use C to diagnose another failure, check
   the original rule and reopen the user's work. Compare with the original
   effort. A new binary alone says little about the second loop.

Record external toolchains, inference, independent review and decisions.
The aim is to eliminate dependence on another coding agent to implement or
rescue the change. A person still owns acceptance. Keep a small independent
way to boot the last good version without a model, even after breaking the
very tool used to make the change. Rehearse that failure before trusting it.
The recovery tool can evolve too, while a separate working copy survives.

The existing [five supervised changes](../../openspec/changes/qualify-personal-daily-development/roadmap.md#supervised-self-development)
are a rehearsal. Keep that milestone, full daily-use qualification and
this two-transition proof distinct.

## What counts as success

A small change should be possible where its need first appears. A deep change
should be possible entirely through Alan's own development workflow. A broken
change should leave the user able to work and investigate the failure.

The [first experiment and handover design](../../openspec/changes/archive/2026-12-31-qualify-alan-self-hosting/design.md)
make each claim falsifiable. A demo, a successful build and even one reviewed
self-edit each leave the most important question open. Can the resulting
Alan make and verify the next improvement?

Rust gives the changing environment a dependable foundation. Plan 9 makes
its parts accessible and composable. Emacs and Lisp machines show how close
using a program can be to changing it. Language models let a person begin
that change in their own words.

The lasting measure is what happens to ownership over time. With each
improvement I should have more ability to shape the computer I rely on.
Alan itself should be the first program I can keep making my own.
