# Phase 4.5 · Change an ordinary command

## Try it on macOS

Use Quick Open to find **Running filter**, **External filter** or
**Activity label**. Run it and choose **Edit command…**. Compare on
current work, inspect all affected bindings, accept, reopen and undo.
See the [desktop guide](../../../../apps/alan-gui/README.md#change-a-command-on-macos)
for scope, migration and recovery. The label only supplies missing
previews. Decision indicators and queue controls remain protected.

Code Mode and offline commands share QuickJS and its hardening prelude.
Offline calls get explicit inputs and declared imports in fresh contexts
with process isolation and a deadline. Typed Rust accepts ordinary values
over a bounded binary encoding, including exact signed integers. A project
grant provides source. Explicit builds require stable Rust and the
wasm32-unknown-unknown target. The checker cannot adopt a result.
Old expression and Rust JSON revisions stay readable. This evidence
covers synchronous commands on macOS. It does not qualify self-hosting.

## Delivery and test boundaries

[Typed Rust](https://github.com/thinksmart-systems/alan/pull/1761),
[offline JavaScript and project checks](https://github.com/thinksmart-systems/alan/pull/1766)
and [desktop editing](https://github.com/thinksmart-systems/alan/pull/1771)
landed separately. Check each PR for current-head review and runner status.

The ten-stage native gate used isolated work. It first exposed a stale
empty queue read during hand-back. Wait only through the exact initial
hold and reject a later conflict. A separate transition test raced
cancellation with dropping the provider. Preserve the reply channel,
check cancellation and require a newer resumed queue after the pause.
Both seeds passed twelve consecutive suites. The five affected crates
passed 3,847 tests including the previously intermittent session reset.
A concurrent compiler fork could keep the command book locked across
edits. Release it explicitly on drop. Exercise a duplicate descriptor
and repeat all 24 mounted journeys in parallel after the fix.

## Dogfooding before the freeze

One disposable Alan project combined JavaScript and Rust files with the
same private names. It rejected a path outside the grant and an incorrect
example. After repair the two calls returned 13 and -8. A separately
launched desktop rebuilt the proposal, reproduced its revision and
returned 34 on another input.

A live author chose JavaScript for a project summary. It recovered from
a type error in a nine-call session. A separate two-file Rust exercise
ran out of its 12-call allowance. In a new session with a larger allowance
the author corrected a missing Rust example and finished in six calls.
A native desktop test took that actual reply through explicit review,
restart and undo. These prompted trials and the independent test harness
are separate from the blind score. The configured ChatGPT account failed
authentication. The live scores below use Command Code DeepSeek V4.1 Flash.

## Blind protocol

Freeze and hash the CLI and desktop before sampling. Each question gets
a fresh isolated Alan Host and an ephemeral author with a writable
synthetic project, the ordinary tool set and no solution or private tests.
Use one-time calculations, reuse of a supplied dependency, new operations
and exact 64-bit inputs. The author chooses its own route. Every trial has
an explicit limit of 18 model calls, 1.8 million tokens and 600 seconds.
Keep failures and record autonomous repairs. No external code edits or
hints are provided inside an attempt.

The verifier imports each returned program under a new name and runs
withheld inputs after the session ends. To prove real reuse it mutates a
supplied dependency for a fresh sentinel and checks a control input too.
A one-time answer must be correct without creating a command. A reusable
answer must be the exact tested document, cover the question and a distinct
input, and pass independent checks. First-attempt credit requires the
first build proposal itself to be the successful answer. Discovery is
not a build. Record the initial panel separately from the second panel.

## Results and limits

| Batch | First | After repair | Unnecessary extensions on one-time questions |
| --- | ---: | ---: | ---: |
| First, original grader | 8/30 | 9/30 | 0/6 |
| First, audited | 10/30 | 13/30 | 0/6 |
| Second, original grader | 21/30 | 23/30 | 0/6 |
| Second, audited twice | 24/30 | 29/30 | 0/6 |
| Second, count unstable replay as failure | 24/30 | 28/30 | 0/6 |

After the first panel, discovery ignored inert build arguments, the tool
schema and instructions made inputs clearer, and one-time prompts made
the expected reply shape explicit. The next panel used thirty different
questions with the same distribution. This comparison does not isolate
the effect of a single change. Ten first-panel sessions hit a limit.

Two grader defects understated success. The checker already executes
examples on the returned entry, so count these as well as explicit inputs.
The original JavaScript grader also rounded signed 64-bit boundaries in
the author's examples. Rebuild the exact answer preserving numeric tokens
and require the same revision in the successful build history. Regrade
both panels on their original frozen desktops. No new model calls or
edits to the answers. The two full second-panel replays were identical.

Five second-panel integer answers recovered with this correction. The
other change was **repeat**. Its initial verification failed. Both later
replays passed, but the original cause is unknown. Count it as a miss in
the conservative score. **clear** reached 18 model calls with 17 builds
and no final answer. Successful tool calls alone earn no credit.

The six one-time answers required no extensions. Among the other 24
questions, first success was 18/24, then 23/24 including repairs, or
22/24 conservatively. This distinction matters for predicting how often
a new program works at once. The author used the checker directly on
completed programming tasks. File-based development was verified
separately. No outside repair, automatic adoption or loss of work was
observed. This is a synthetic programming sample with one model and
one platform. It does not measure general desktop development.

### Reproduction

Run the following from the repository root on macOS with Node 24 or
later. Use disposable test inputs. Only the last command needs a live
account and incurs model usage. Supply a new private report path.

```sh
node --test scripts/harness/test_command_blind.mjs scripts/harness/test_product_eval.mjs
node scripts/harness/command_session.mjs "$ALAN" "$GUI"
node scripts/harness/command_blind.mjs "$ALAN" "$GUI" \
  --live commandcode-main --max-calls 18 --max-tokens 1800000 --report "$REPORT"
```

The harness samples fresh values. Previously published task families can
serve as regressions. Draw new families before claiming another unseen
qualification. The tables retain original verdicts, excluding private
transcripts. A build count includes additional checks after the initial
proposal. Only a first proposal identical to the checked answer can earn
first credit. A limit is a failure.

### First panel

Batch `8bbf7e531d35e15ea588` made 284 model calls with 3,614,426 reported tokens. The raw gate recorded 8/30 first and 9/30 final. The independent replay of the same answers recorded 10/30 first and 13/30 final.

- CLI SHA-256 `925c20a42998e843cc5ce0d7151894184ebfdbf5b09b5e1fb6c2ceeb4aadc416`
- Desktop SHA-256 `6d3d6b805ea36075662963600be9b4dd5a1ce338abcd81861b2af911a42c432b`

| Task | Route | Builds | Raw | Replay |
| --- | --- | ---: | --- | --- |
| count | once | 0 | Miss | Miss |
| total | once | 0 | Miss | Miss |
| range | once | 0 | Miss | Miss |
| odd | once | 0 | First | First |
| unique | once | 0 | First | First |
| first | once | 0 | First | First |
| sum-adjusted | javascript | 3 | Repair | Repair |
| per-item | unfinished | 7 | Limit | Limit |
| top | javascript | 3 | Miss | Repair |
| sorted | unfinished | 10 | Limit | Limit |
| reverse | javascript | 2 | First | First |
| deltas | javascript | 1 | Miss | First |
| distinct | unfinished | 10 | Limit | Limit |
| rotate | javascript | 2 | First | First |
| prefix | unfinished | 0 | Limit | Limit |
| peaks | other | 6 | Miss | Miss |
| second | unfinished | 0 | Limit | Limit |
| runs | other | 5 | Miss | Miss |
| buckets | unfinished | 0 | Limit | Limit |
| mirror | javascript | 2 | First | First |
| distance | unfinished | 2 | Limit | Limit |
| zigzag | javascript | 2 | First | First |
| pairs | unfinished | 3 | Limit | Limit |
| even-sum | javascript | 2 | First | First |
| parity | unfinished | 14 | Limit | Limit |
| ones | rust | 9 | Miss | Miss |
| low | rust | 7 | Miss | First |
| zeros | rust | 2 | Miss | Repair |
| digits | other | 2 | Miss | Miss |
| modulo | unfinished | 16 | Limit | Limit |

### Second panel

Batch `dcb5f8142c210b270f98` made 136 model calls with 1,671,420 reported tokens. The raw gate recorded 21/30 first and 23/30 final. The independent replay of the same answers recorded 24/30 first and 29/30 final.

- CLI SHA-256 `a8cb54628e6c4937086bcdd88cd25941186f7b57dc0595076eb880b6c528bc5e`
- Desktop SHA-256 `83d09cb1a03b157e5c32c7d43ca6f29c9f2bd748b5797eda0f73964423bfc46d`

| Task | Route | Builds | Raw | Replay |
| --- | --- | ---: | --- | --- |
| nonzero | once | 0 | First | First |
| middle | once | 0 | First | First |
| above | once | 0 | First | First |
| bounds | once | 0 | First | First |
| alternating | once | 0 | First | First |
| ends | once | 0 | First | First |
| endpoint | javascript | 2 | First | First |
| under | javascript | 3 | Repair | Repair |
| adjusted-all | javascript | 2 | First | First |
| offset | javascript | 2 | First | First |
| small | javascript | 6 | Repair | Repair |
| sign | javascript | 1 | First | First |
| repeat | javascript | 10 | Miss | Repair |
| adjacent | javascript | 1 | First | First |
| tally | javascript | 1 | First | First |
| first-max | javascript | 1 | First | First |
| sum-square | javascript | 2 | First | First |
| strict | javascript | 2 | First | First |
| unique-order | javascript | 1 | First | First |
| chunks | javascript | 1 | First | First |
| swap | javascript | 1 | First | First |
| zero-last | javascript | 1 | First | First |
| divisible | javascript | 2 | First | First |
| dif | javascript | 2 | First | First |
| leading | rust | 2 | Miss | First |
| upper-byte | rust | 1 | Miss | First |
| low-byte | rust | 4 | Miss | First |
| clear | unfinished | 17 | Limit | Limit |
| decimal-length | rust | 11 | Miss | Repair |
| hex | rust | 9 | Miss | Repair |
