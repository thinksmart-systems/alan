# Self-development on macOS arm64

## What the operator can repeat

With a foreground Alan I can change the command checker, try a fresh
executable on the same work, and give that executable the next defect.
The scope is supervised CLI development, command evaluation and recovery
on disposable data. The installed daily app stayed available throughout.
No installer, unattended upgrade, signed release, GUI rendering or
longitudinal reliability claim follows from these runs.

The [run index](runs.md) includes failures. Each of the five problems
needed feedback or another attempt before independent acceptance. First
pass was **0/5**. The five authoring groups used 24 sessions and 715 model
calls, including interrupted and failed attempts. Across calls the meter
counted 39,704,480 input plus output tokens, including repeated context.
Those counts exclude separate boot requests, integration, C and blind
evaluation. This does not qualify the daily-use sample.

### Who did what

- Foreground Alan read repository instructions and source, edited the
  product and its regression tests, ran commands, inspected changes,
  corrected failures and requested launches. A and B used Command Code
  DeepSeek V4.1 Flash through a local relay to the governed Host. The relay
  transported model responses. Alan's tools executed the edits and checks.
- The operator (Codex) specified the problems, prepared disposable source
  and build caches, reviewed diffs, reported failing behaviors, collected
  status, integrated commits, wrote independent tests and operated delivery.
  No operator edits to product code. When a mainline change overlapped
  the Code Mode prompt, A resolved it. See [command verification](../2026-12-31-develop-commands-in-alan/verification.md)
  and [reuse](../2026-12-31-develop-commands-in-alan/reuse.md) for the five checks.
- The verifier and recovery supervisor ran outside the writer's grant.
  A governed foreground process had one disposable writable project and
  no authority over the verifier, daily stores or promotion. The supervisor
  held the criteria, receipts and original build separately. Test homes were
  isolated because these checks intentionally revoke grants and kill Hosts.
  The shared installation supplied live inference and project milestones.
- The operator accepted only a digest-bound test handover under the user's
  instruction to run both generations. Adopting either build for everyday
  work would require a separate owner decision. The control plane and
  verification harness are still external dependencies.

## Five product changes

| Task | Observation after correction | Delivery |
| --- | --- | --- |
| Extract a helper | 18 equivalent inline, JS and Rust results, including the 64/65 boundary and 128. Runaway and excessive work still failed. | [#1790](https://github.com/thinksmart-systems/alan/pull/1790) |
| Locate a failing example | Five withheld failures identified their location without disclosing the private marker. | [#1790](https://github.com/thinksmart-systems/alan/pull/1790) |
| Discover the actual types | Compared discovery with native call sites, including absent facts and different output types. | [#1788](https://github.com/thinksmart-systems/alan/pull/1788) |
| Reuse a computation | Ten native tests and fifteen scripted CLI cases covered a shared source file and refusal of ambient access. | [#1793](https://github.com/thinksmart-systems/alan/pull/1793) |
| Retire a legacy expression | 30 results and 50 refusals agreed. The old revision remained available after pin, restart or undo. | [#1791](https://github.com/thinksmart-systems/alan/pull/1791) |

A separate live challenge asked for the Unicode scalar count in one field
of a work record. Alan discovered the contract, encountered two refusals,
corrected its typed Rust proposal and verified a counterexample. Six
withheld inputs passed (6 model calls, 36,215 tokens, 74 seconds).
An earlier run exposed a different Wasm digest with a relocated toolchain.
The replay used the same canonical toolchain path on both sides and kept
the identity check. Separately, local ChatGPT blind review could
not complete. One attempt was refused at access time. Three later runs
including the delivery revision failed at authentication. None passed. The fallback is for
quota failures only. GitHub PR review is tracked independently.

## Candidate identities

Checkout A and build with the pinned Rust toolchain and the committed
lockfile. The author used `cargo build --offline --locked -p alan --bin alan`
with the full commit in `env.ALAN_BUILD_COMMIT` for B and C, plus the
personal-method executable. See [commands and exits](runs.md#commands).
The candidate commits identify local source before squash and mainline
integration. Subsequent PRs have their own histories and checks.

| Build | Source commit | Launched CLI SHA-256 |
| --- | --- | --- |
| A | `c76ca8bf52e841c0c8c8b3cc368cfc3b892c5b29` | `67f8f54895a4c26260731df3658bf6e5930efe2dfc61b56e624d059a8ffed84f` |
| B | `df545012881d0e0d2e255e7ad0041b5f7bcd31d4` | `785fff01e589b717db3cc0d5557b1c94bce5b50a16e4185a09e5193c825b2979` |
| C | `1e71855960d6a9a52fba97bac19a0e63fc3a8196` | `dbcfcb0f400f766ec6a4ee133f57c8d719f297f6ab5265f782b289774ac5a2fd` |

On each clean source an independent build directory produced a second
CLI, the desktop binary and the command package. Checked their identities
and discovery output. Build digests differed. All handover and behavioral
replays below used the original pinned CLIs. A separate B test run passed
23 command tests plus one opt-in Rust check and 22 native desktop tests
plus two opt-in Rust checks.

A first attempt to nest a workshop worker inside the tool's own sandbox
failed. The launcher refused the missing request. The independent verifier
ran the native cases outside the nested sandbox. The foreground author
ran its own unit tests, compiled and executed the new CLI and command, and
submitted a one-use launch request in the build directory. An independent
launcher checked the author identity, tests, clean source and candidate
hash before starting the candidate Host and verifying its boot ID and PID.
No protection was removed to make a nested launch work.

## A fresh change made by B

A failed source lookup used to say which kind of error occurred but left
the author searching all definitions and modules. Four pilot failures
were all refused. None identified the failing definition.

B changed the source reader and wrote regressions in [#1798](https://github.com/thinksmart-systems/alan/pull/1798). Independent feedback
caught two disclosures through unsafe labels. B fixed both but hid three
ordinary localized names. One search-heavy session ended in a transport
error without editing the source. The retry was restricted to the same file.
B added two tests, observed both fail and passed all ten after correction.
Independent CLI replays passed all six privacy and three localization cases.
The [delivery](../2026-12-31-develop-commands-in-alan/verification.md#locate-a-broken-source-file) retains the final delta with SHA-256
`f287f14d22f51089a4ad6db3a97b0da2c6a2cd686d628eb5648de63de1bd8cef`.

After the C launch, a held-out generator produced 16 new cases with
randomized names, file or inline programs and shuffled definitions.
Half the failures were in modules. Cases mixed unsupported file types,
non-string paths and conflicts between file and inline sources. Both
pinned CLIs received identical bytes through real `check_command` calls
from a scripted provider. The grader required the failing definition and,
where applicable, the module. It checked refusal and planted markers
separately. Neither side received repairs or model assistance on this run.

| Build | Correct location | Refused | Marker leaks | Tool calls | Total time |
| --- | ---: | ---: | ---: | ---: | ---: |
| B | 0/16 | 16 | 0 | 16 | 13.016 s |
| C | 16/16 | 16 | 0 | 16 | 13.035 s |

This measures location accuracy for one family of failures. Whole-run times
include startup and scheduling on a busy machine. They cannot establish a
speedup or show how quickly a model can fix an arbitrary bug. Fifteen
earlier CLI reuse and confinement cases also passed on C.

| Transition | Independent rebuild SHA-256 | Accepted artifact receipt SHA-256 |
| --- | --- | --- |
| A to B | `980419548edb38f19fad4c381e64fa044ba2f9efc61e3056625f3c1c7b2bd5e4` | `da48fcb129ea7c48d02a6e7e99433e2161ddbf6020c2bf0df2dc741ce14d8758` |
| B to C | `8c740a14d0d2b06d884dcb29cb58185d2c66f9f64455d2ed061c0b3fd5944de6` | `530038718613e0d29646d3078cf9e5d6443e9783fea1e8f2de294196239a67e5` |

## What survived a transition

For each pair we first booted beside the predecessor on an independent
store and cancelled the candidate. We rejected a mismatched image,
revoked and replaced grants, failed startup and reuse of a stale goal
receipt. We crashed the test Host before handover and again after draining
the predecessor and starting on a compatible copy. A second writer failed
to start. Recovery ran without inference. The predecessor could still
read its original memory. The newer memory and an incompatible definition
were kept apart from the restored snapshot. The old reader refused the
definition and the independent check still rejected the changed input.

This fault injection used staged copies, a synthetic work ledger and an
external supervisor. Six engine regression tests separately covered
unknown external outcomes. A test ledger cannot establish exactly-once
delivery by a remote service.

### Recheck work across all three versions

Run the following command on trusted local builds. Each argument of the
form `SHA_*` is the independently recorded file digest for its executable.
Different builds may have different digests even for the same source.

```sh
node scripts/harness/replay_generations.mjs "$A" "$SHA_A" "$B" "$SHA_B" "$C" "$SHA_C"
```

The operator's independent replay uses a loopback scripted provider, real
MCP controllers and ephemeral test homes. The first executable operates
the control plane. Each successive executable owns the active Host.
The observer checks receipts and actual file changes after interruptions,
revocation, a refused restart, explicit regrant, compaction and two resumes.
One run ends with a final denial. The other allows the requested change
only after an explicit release. Both require three fresh boots. This
exercises continuity independently of live-model task completion.

### Repetition and a failed observer run

A preliminary version placed the test home directly under the user's home
directory. Two replays there reported a file change on a held target.
One diagnostic run captured a change notification with the original open
descriptor's modification time unchanged. A repeat with more instrumentation
passed. An idle control without Alan produced no events. This does not
identify the source of the earlier notifications. We did not count those
runs as successes or relax any assertion.

The checked-in replay uses the same short temporary root as the existing
recovery harness and keeps verifier logs outside each test home. One local
test invocation missed the script during a branch switch and did not run.
On a fixed export, three consecutive repetitions passed both scenarios,
with 18 distinct boot IDs. Negative checks refused duplicate builds and
a mismatched digest before any launch.

## After the handovers

Review of #1793 found a difference between a direct call and the tool
registry. The frozen C CLI rejected an explicit JSON null. We gave this
new finding to A in a separate session on C's source. A reproduced it
through the registry, wrote the correction and rebuilt. That session
(`fixNull`, 18 calls, 386,931 tokens) is separate from the initial five
tasks and from B's work on C. Neither handover covered this correction.
See the [four inputs and results](../2026-12-31-develop-commands-in-alan/reuse.md#explicit-null).

### Regression on the delivery branch

The corrected candidate still passed the 16 source failures. We then
built the delivery head `43694ecc218ceb72a5726ed22f2cfd88bd720eb1` against
the merged changes. Its CLI SHA-256 was
`b44b49517fcffd2999ae271e580b39276f473100d2be4e8550ca9cf81c4eb4a1`.
On this CLI all 16 source cases, 15 reuse cases and four registry
cases passed. These were repeats of the same inputs. We also replayed
both interruption scenarios using this CLI in place of C. The observer
verified six distinct boots across the two scenarios. These checks are
separate from the original handovers and the first blind comparison.

## Using nshs directly

During qualification [NSH #9452](https://github.com/longbridge/nsh/pull/9452)
landed on main. We built the unmodified merge
[`c25e5f0`](https://github.com/longbridge/nsh/tree/c25e5f0fb8ec64a04add3b83cab965b5494c2a17)
with `cargo build --locked -p nsh-cli --bin nsh`. Its lockfile pins
[nshs at 5cf893b](https://github.com/longbridge/nshs/tree/5cf893be5c61e5748df6ca1f0def9f1b07aa0ad0).
The installed 0.11 CLI lacks the option and the runtime identity API.
A later NSH snapshot [54071e2](https://github.com/longbridge/nsh/blob/54071e220dd1311f9c1124fe9f030548d3a2ee4e/crates/nsh-engine/src/lib.rs#L7006)
failed to compile the dual-engine dispatcher (`list_item_type`).
The pinned build required no local upstream changes.

Run the [trusted test app](../../../../scripts/harness/nsh/commands.test.ts)
with that CLI. Set `NSH` to its absolute path. From the Alan repository
root, copy the fixtures to keep NSH's test outputs outside the checkout.

```sh
(
  set -eu
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  cp scripts/harness/nsh/*.ts scripts/harness/nsh/*.tsx "$work/"
  cd "$work"
  "$NSH" test commands.test.ts runs.test.ts --reporter json
  "$NSH" test commands.test.ts runs.test.ts --nshs --reporter json
)
```

The two runs used the same ordinary [functions](../../../../scripts/harness/nsh/commands.ts).
A typed binding supplies the signature outside each JavaScript expression.
The app imports the functions, combines them and renders the result.
The tests read `runtimeInfo().engine` and compare it with the app's own
label. Check the reported test names for `quickjs` and `nshs` respectively.
The initial app had three tests. The final app has six per engine.

The delivery CLI ran seven corresponding Code Mode inputs from a
disposable project. All seven results agreed, including zero, empty
output and composition. For the last two inputs the worker received
the two functions nested in a single expression. No call accessed the
namespace from inside the worker. These examples use the filter from
[the file-mode test](../../../../crates/tools/tests/codemode_integration/pure_file.rs),
the count expression from [migration](../../../../apps/alan-gui/src/method/program/migrate.rs)
and the labels function used in the reuse panel.

Two changes to temporary copies checked the limits. Declaring the
labels result as `number[]` produced `NSHS2001`. Moving count into a
plain `.js` module and importing it directly passed on QuickJS and
failed on nshs with `NSHS2020`. This is a headless developer check on
trusted source. It does not run arbitrary project code in an NSH host,
switch the shipped worker or establish performance or sandbox parity.

### Alan wrote and ran a typed module

The operator supplied a trusted app, three cases and a deliberately wrong
return type. In a separate disposable project the [delivery CLI](#regression-on-the-delivery-branch)
read the upstream diagnostic, repaired the type and wrote `runs` and
[its tests](../../../../scripts/harness/nsh/runs.test.ts). For example,
`["a", "a", "b", "a"]` becomes three groups with counts 2, 1 and 1.
The implementation uses a TypeScript record type for the output.
The Host refused an attempted shell write. Alan continued with its file
tool. Alan ran both engines itself and passed all six tests on each.

After the implementation was frozen the verifier generated 16 held-out
sequences including empty labels, non-ASCII text and repeated groups.
A separate grouping implementation checked values and input preservation.
All 16 passed on both engines. Review flagged a read before the start
of the array on the first iteration even though the examples passed.
Alan guarded the access and reran both suites. Independent replay on the
final module passed 22/22 per engine including the same 16 cases.
No tests were skipped or retried. The hidden sequences stayed outside
the authoring directory. These results measure compatibility on the
sample and do not establish speed or general runtime equivalence.

Both live sessions used the same foreground authoring route with the
delivery binary and a project-local upstream CLI. The initial exercise
used nine model calls and 79,041 tokens. The follow-up used seven calls
and 67,689 tokens. They are separate from the five development tasks.
The resulting module has SHA-256
`2a0c6f32ed5e6e41ca1b9cf23fa09b14fae4ac78cfec9abdac503f8816d0ff9f`.

## Delivery checks

On the combined development tree before the registry correction, `cargo nextest run --locked --workspace`
passed 5,785 tests with no retries. There were 23 skips. The additional
desktop, typed Rust and CLI runs above exercise separate paths. The
archive rehearsal passed all five Quint checks, repository static checks
and the normal OpenSpec gate. Running the extra strict check on all
canonical specs reported the same 135 length warnings across 36 specs
before and after. Both new deltas passed strict validation.
The first post-review quality gate failed in the timed benchmark and the
seeded fixture test. A full repeat on the same commit passed all 34
script suites, Rust checks and standalone packaging without changing
the assertions or timeouts.

## What remains

The author still needs supervision to narrow slow searches, diagnose a
missing toolchain or grant, manage inference failures and evaluate review
feedback. Candidate launch depends on a verifier-owned supervisor.
Automatic activation on a live profile, live store migration and recovery
from every possible effect remain outside this scope. The qualification
does not replace the product reliability gates or a release decision.
