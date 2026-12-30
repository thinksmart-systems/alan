# Personal methods · Phase 3.5

## What changed for a person

Open Quick Open and choose **Personal methods…**. Load a saved name or
paste a new definition. A record predicate gives eligible matches priority
within each class. A list method displays its result. To share a method,
choose **Ask Alan…**, review the recipient, source, examples and language
description, then **Add to message**. Write the request in chat. No live
rows, access handles or automatic send. Pasting the reply back into the
editor is still a manual step.

**Try in Monitor** or **Try in Quick Open** previews changes to named definitions with their followers.
**Try a copy** keeps its own document. Review each affected use and press
**Apply changes**. Search previews use available live work, then apply to
actual search matches. A new observation invalidates an open comparison.
**Use default** removes the personal binding. **Undo last change** recovers
one previous library on this device.

## What is reusable

A document names a graph of pure definitions. One can call a selection
from a sort and call the sort again from a summary. Self-calls and cycles
are refused. A method can receive ordinary records unrelated to Alan.
The two native consumers still have to supply authorized facts and own
how they display a result. Other tiles do not acquire facts by being
pointable. See the current vocabulary via
`echo '{"op":"discover"}' | alan-gui --methods --json`.

## Evidence

The executable was frozen before drawing data. No production work, source
checkout or grading code was sent to a model. The independent checker used
separate processes. These are small engineering probes, with no claim about
reliability on a population of tasks.

- On build `6b50e3cfbebc`, an independent Python oracle (seed
  `180144628137375`) agreed on 64 four-level compositions and 64 refusals
  split across cycles and missing fields. DeepSeek Flash first produced
  a working sort, then invalid length syntax for grouping. Both final
  answers passed 26 lists each. A timeout and one empty budget-limited
  retry were not passes.
- On `734d92d87943`, two new tasks started with a wrong output envelope.
  After the parser diagnostic, both answers passed all 58 comparisons per
  task (6 boundary records, 26 selections, 26 results). Grouping seed
  `24cee4b65cfb8bfb846d5891e0d67e3c`, stable ordering seed
  `45ecc3df1493f776b35be9a4f684ff2d`. This led to explicit authoring
  instructions in discovery. An Astra attempt returned an authentication
  error. There is no Astra outcome.
- A separate DeepSeek trial saw only a three-definition inspection and
  the expected behavior. It chose a record at the inclusive threshold 11.
  The old method returned 0 instead of 1. Given that measured result it
  fixed the predicate, preserved the other definitions and examples and
  added the boundary case. The production proposal path, 30 new lists
  and stale-base refusal passed. The harness drove the tool calls.

To run another blind trial, build the GUI with the lockfile. Run
`node scripts/harness/method_eval.mjs BINARY`, give only its prompt to
the author, then pipe their program to
`node scripts/harness/method_eval.mjs BINARY TICKET`. A ticket binds the
seed to the executable digest. The harness makes no model calls.

After clarifying the public return format, DeepSeek V4.1 Flash through
the Command Code account in Alan passed two fresh tasks on the first
attempt against `1468d513ce61`. Grouping seed
`042efd05625617aee3bcfe12ab14b6a4`, stable ordering seed
`9a3eebdcd347fabe917c411bb7ba1631`. Each passed 6 + 26 + 26 checks.
The earlier failed attempts are separate trials.

## Integrated verification

- `just quality` passed 31 suites and the Rust and packaging checks.
  `just verify-fast origin/main` ran 565 tests, all passed, four skipped.
  On a development build, saving a teaching example reset the trial page.
  Observing the personal binding without subscribing the outer page fixed
  this. The mounted tests also cover choosing the intended destination,
  attaching a single frozen object, stale evidence and ordinary search.
  An additional concurrent single-process run had one transient preference
  write failure. It did not recur across 20 individual runs, a complete
  single-process rerun and two nextest runs. Its cause was not established.
- `node scripts/harness/product_gate.mjs` used the quality CLI and the
  integrated GUI and library test binaries. All ten stages passed,
  including thirteen mounted journeys, cold launch, scoped launch,
  transfer of known and unknown outcomes, native supervision and loopback
  Agent behavior. Operated runtime: macOS 27.3 arm64 with NSH background
  mode. No foreground pixel, physical input or release qualification.
- GUI `cad49de04823` matched another independent post-build run of
  64 four-level programs and 64 refusals (seed `261809751797913`).
  The real model experiments above preceded the final UI corrections.

## Delivery

- [P0](https://github.com/thinksmart-systems/alan/pull/1729) reviewed at
  `5185bf8e48`, squash `2135a8434`.
- [P1](https://github.com/thinksmart-systems/alan/pull/1731) reviewed at
  `a4792d5779`, squash `f52ad25b5`.

Both exact heads received Codex no-major-issues receipts and had zero
review threads. With explicit owner authorization both were merged while
only macOS runners were queued, leaving the dependent aggregate pending.
Desktop E2E and Agent behavior passed on both, after the merge for P0
and before it for P1. A queued Rust Quality job is not a pass.
