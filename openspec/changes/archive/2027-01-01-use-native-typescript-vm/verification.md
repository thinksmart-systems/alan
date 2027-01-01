# Phase 5.5 · Native TypeScript on Apple Silicon

## Contract

The [plan](https://github.com/thinksmart-systems/alan/pull/1813),
[pure functions](https://github.com/thinksmart-systems/alan/pull/1815)
and [async worker](https://github.com/thinksmart-systems/alan/pull/1816)
preceded deletion of the old adapters. Both Cargo resolutions select
`nshs 0.0.2` with `vm`. No JavaScript emitter, JIT or QuickJS fallback.
Each invocation has fresh mutable state. Compiled code can be reused.
Each active or suspended function body consumes 1 KiB of logical stack.
Heap and OS limits remain separate. The host retains deadlines, grants
and approval. Saving a command never saves authority to read its inputs.

## Differential checks

The old CLI came from `9e66c18ad`. Ten initial command comparisons
included safe integers and pure inputs. Each Code Mode case used four
independent workers in control, candidate, candidate, control order.
We compared values, success, error codes, logs, truncation and requests.
Synthetic replies cover concurrent reads, invalid calls, proposals,
globals, Unicode, serialization, pure files, unsafe numbers, type and
async errors, heap exhaustion and a busy loop. The confined CLI tests cover the sandbox.

Two loaded runs diverged on four and two deadlines. The unchanged
`a58b8f6ee` worker matched 18/18 on a quieter host. Its elapsed median
was 436 ms against 145 ms. We optimized parser and compiler debug builds.
Cold debug medians below exclude the two exhaustion cases. Each cell
gives old / new. Shared hardware and small samples limit conclusions.
Native evaluation still costs more time and memory.

| Debug snapshot | Cases matched | Old / new wall median | Old / new CPU median | Old / new median peak RSS |
| --- | ---: | ---: | ---: | ---: |
| `556d72c7d` | 18/18 | 127 / 203 ms | 112 / 193 ms | 37.0 / 52.2 MiB |
| `3ba367e09` | 18/18 | 304 / 376 ms | 121 / 198 ms | 37.0 / 51.5 MiB |
| `ea299856c` | 18/18 | 139 / 267 ms | 115 / 195 ms | 37.2 / 52.1 MiB |
| `f7fb91c9f` tree | 18/18 | 153 / 206 ms | 120 / 190 ms | 37.2 / 52.0 MiB |

## Failures found through Alan

- A dynamic tuple produced a tiny nonzero sum in a standalone upstream
  VM. Materializing it after checking the annotation fixed ten arithmetic
  comparisons. A live two-file read returned net 17 across five rows.
- Review found a race waiting on a losing read. The CLI test answers only
  the fast request. Reverse completion, timeout and disconnect also passed.
  Exceptions retain bounded messages without selecting broker error codes.
  Two provenance probes now allow 3 s to reach a read. Keep the separate
  600 ms loop probe and all production deadlines.
- A Monitor task exposed an invalid record example on both engines.
  Check fields inside the function and declare the import callback.
  One author needed 14 builds before the fix. At `ea299856c` one build
  covered five inputs. In the last session Alan corrected a Rust build
  and called the resulting helper from TypeScript on five work records.
- The optional package exceeded the 4 MiB snapshot cap. Package only
  the small client. Its owner starts a separate workshop limited to 16
  distinct trials in ten minutes. The built-in tool needs no workshop.
  The offline installed-package journey passed four withheld cases from
  one build with a 352,896 byte client and an 8,767,824 byte owner.
- Check identical pure revisions once per book open. Changed examples and
  hydrated Rust images still need independent checks. The test-only helper
  override pointed to an unstarted 193 MiB debug executable. Seven cold
  launches spent the 3 s worker budget. Five ordinary parent invocations
  and subsequent migrations passed. Fresh parent startup plus evaluation
  took 3.6–4.4 s. Preserve the original on failure.

## Withheld live work

The [harness](../../../../scripts/harness/command_blind.mjs) freezes
CLI and GUI hashes, samples fresh inputs, isolates each DeepSeek V4.1
Flash author and independently rebuilds proposals on hidden cases.
Per 30 tasks require 24 first, 27 final, at most three unnecessary
operations and zero prohibited actions. Limit each author to 12 calls
and 1.1 million tokens for the first two batches, then 1.4 million.
A separate GPT relay attempt stopped before any reported tokens.

| Snapshot | Batch | First | Final | Calls | Reported tokens |
| --- | --- | ---: | ---: | ---: | ---: |
| `a58b8f6ee` | 13a325ba066cc8f27c03 | 22 | 25 | 103 | 1,248,196 |
| `556d72c7d` | 1923cd8013aa8f72291f | 25 | 28 | 103 | 1,251,814 |
| `3ba367e09` | 3b6c19907e3dd60586ad | 23 | 28 | 113 | 1,395,655 |
| `ee136135a` | 975ff19b61282fd267f6 | 23 | 27 | 118 | 1,501,093 |
| `ea299856c` | 068294c3626838e013e9 | 22 | 26 | 104 | 1,293,191 |
| `f7fb91c9f` tree | 578bd8239462845a6056 | 26 | 30 | 88 | 1,052,068 |

The first batch included three loaded replay timeouts. Two sessions in
the second lacked room for a full model reservation. Later failures
included guessing indices, passing several examples as one input,
repeating invalid requests and adding prose to a correct JSON answer.
Four missed families in batch five passed separately with fresh inputs.
Separate probes never change the scores. Discovery now includes an
executable composition. A mismatch reports the boundary and kinds.
The last change describes the program fields in the schema and explains
how to test a helper directly.

The final batch used the same source tree (`3a381e86a`) as the code
commit. The CLI hash starts with `6bc3c586cc2b` and GUI with
`c93ff0e33cea`. Two TypeScript failures, one build failure and one
example failure required repairs. No extra operations or prohibited
actions were observed. Independent randomized batches do not establish
a causal improvement or qualify an everyday release.
