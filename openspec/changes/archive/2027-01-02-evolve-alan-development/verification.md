# Changing a development tool while using Alan

## What is being tested

A user loses over a minute looking for an implementation and later loses
a working calculation when its file changes. Can Alan improve the tools
it uses to solve the next problem, keep working software available and
show what survived? This is supervised work on a macOS arm64 CLI. It
does not qualify an installed upgrade, an unattended self-update, a GUI
workflow or a formal daily sample.

The operator gave each author the problem, a disposable snapshot of the
public project, offline Cargo dependencies and a compiler. Each real
foreground Alan Process used its own Tools and a single writable project
grant. Command Code DeepSeek V4.1 Flash supplied the live turns through
the existing Host. The controller, expected results, comparisons, authority
and acceptance stayed outside the grant. We used separate homes because
the tests kill Hosts and revoke access. No candidate owned the daily
profile.

The operator prepared the test harness, chose targets, measured stacks,
reported failing observations, transferred patches, integrated commits,
checked the trees, operated GitHub and chose isolated trials. The authors
edited the Rust implementation and its tests, ran builds and submitted
requests. Staging new paths to include them in a review diff is an
operator step. A process ending successfully only tells us a turn ended.
The checks below use actual commands, outputs and files.

## A changes search

On a frozen checkout of `de638694331fac52282835ab1eaf6552c7ccf46a`,
the first two live whole-tree searches in one group took 112 seconds
together. The model then ran out of context. The initial relay attempt
also failed. A narrower live run and a macOS stack sample identified two kinds
of work. The Host Mount route repeatedly resolved the same parent paths
within a single read check. The namespace route collected the tree before
matching. The watched project used the Host route. A namespace speedup
alone would have missed it.

The same A wrote both changes across separate sessions. One session hit
the harness call limit with edits on disk. Another ran out of output.
An early attempt optimized a less common path. The operator returned
the ordinary-path criterion and an import issue for correction.
A ran five namespace tests and three host path regressions. The optional
local compiler cache could not be used under the grant. A invoked the
compiler directly for these checks. Three 420-second tool calls expired.
A background process did not survive its call. The operator stopped the
wait and provided a fresh foreground session. The first longer request
exceeded the Bash tool limit. A used 600 seconds and completed the build.

The first request, for `1a97152e6`, was superseded. Its binary and an
independent build agreed on nine boundary cases. Clippy reported a
redundant clone in a new test. A fixed that test, reran the three host
regressions and built the new request. The second quality run hit an
unrelated output fixture which tests file existence before reading its
contents. The 34-test suite and the full gate passed unchanged on retry.

### Search measurements

Replay with a read-only project grant on the frozen tree. Use the same
prewarmed, ignored website dependencies. Compare Tool responses after
removing only Process paths and Action identifiers. Times below include
dispatch until the next provider request, in milliseconds. The provider
was scripted for these measurements. This machine also ran other builds.

| Query | A | Accepted B | Independent B |
| --- | ---: | ---: | ---: |
| Known file, first `GrepTool` | 220 | 205 | 318 |
| Search `crates/tools/src` for first `GrepTool` | 578 | 525 | 384 |
| Absent term in that directory | 546 | 676 | 612 |
| First `pub fn` below `crates` | 2059 | 1669 | 1289 |
| Whole tree, `GrepTool`, 49 results | 73194 | 68729 | 45675 |
| Whole tree, Rust grep functions and calls, 16 results | 56922 | 40768 | 40934 |
| Whole-tree glob for grep names in tools | 55782 | 50592 | 30103 |

A, B and the independent build gave identical answers on 10 project
queries, 4 absolute/relative queries and 9 boundary cases including
hidden, ignored, exact-limit and out-of-grant cases. Four additional
comparisons with a file over 2 MiB matched on all three binaries. The Host
Mount still returned both matching lines in that file. The 2 MiB limit
applies to the separate namespace route. An interrupt during a whole-tree search ended each tested turn as cancelled.

With the earlier, pre-lint B and A started together, four absent searches
under `crates/agent-engine/src` took a median 6483 vs 9492 ms. Known-file
medians were worse at 225 vs 131 ms. Paired broad searches took 87222 vs
100734 and 75621 vs 82360 ms. The glob took 55107 vs 55900 ms.
The samples are small and noisy. Broad search can still take over a minute.

There is stronger evidence for avoided work. On 100 regular entries
the bounded namespace test walks and stats only two files, opens and
reads one, and preserves the truncation flag. Exhaustive mode stats,
opens and reads 100 files and returns 50 matches in order. The host
regression bounds extra lookup work for 31 more deny entries sharing
a parent and rechecks live symlinks on the next candidate. The independent
build passed 16 integration and 8 unit tests, including mount, ignore,
secret-exclusion and stream/clone behavior. A separate interrupted trial
verified recovery and grant revocation.

## B retains a calculation

A ran a project file on `[2,4,6]` and got 12. After the file was changed
to count entries, the command checker correctly rejected the example.
The original answer was still visible, but reproducing it from that file
was impossible. Giving B the new option also failed at Tool validation.

The accepted B used scoped grep on the Code Mode implementation in its
first editing session. It extracted the bounded native command check for
the two existing callers, `check_command` and the pure file branch of
`codemode`. Both use one permit pool. The file branch captures the bytes
it read and an explicit input. It makes a command with the actual return
value as an example, checks it, and refuses if presenting it would change
the evidence. No file reread, new syntax, implicit installation or grant.
Inline Code Mode and ordinary file runs keep their existing roles.

A separate B session reviewed the result and made corrections, including
the combined output budget and the treatment of nested keys with the same
names as error metadata. The operator discarded a stale test run and
required a rebuild. The narrow test build also needed the workspace's
provider features. B passed 33 unit tests. Six of eight file tests failed
inside a nested sandbox. The same test binary run separately passed five
and failed three. A null return was refused before command checking. Two
tests also needed the production CLI as the command evaluation child.
A Rust test runner has no such entry point.

B corrected its assertions and tested projection at its owning layer.
That session hit an output limit after the edits. The operator provided
a clean session with the same B executable to test and request a build.
The reviewer kept the positive and negative production criteria outside
the grant. Rerun them with a macOS CLI and Node 24 or later.

```sh
node scripts/harness/retained_command.mjs "$CLI"
```

The same B compiled both C candidates, passed the 34 focused unit tests
and requested each trial. The nested sandbox still refused four worker
launches in six file tests. Running each exact test executable separately
passed 6/6. Each independent build passed all 34 units, 17 Code Mode
integrations and 4 proposal tests. Both local quality gates passed.
Linux CI rejected an unnecessary return on the unsupported platform
branch. B corrected that diagnostic in `075c7e66d` and the operator
required a new decision. Before compilation the operator also corrected a
build-directory purpose and a stale temporary harness import. Long waits
for the shared Cargo slot occurred outside the live turns.

Both submitted C versions and both independent builds returned a checked
proposal from the evaluated sum. After changing the file, the ordinary
run returned 3 and checking the old example against the new path failed.
Replaying the retained proposal on `[1,5]`, `[-1,1]`, `[3,10,23]`
and `[]` in a different grant returned 6, 0, 36 and 0. The production
test also removes the first project before reuse. Source or nested input
with a synthetic redaction marker was refused. Ordinary fields named
`error_code` and `remediation` worked. Seven more refusals covered
async, ambient access, incompatible types, truncation, null, output size
and inline input. None supplied a command. An ordinary file invocation
returned its value without a proposal.

Both submitted C builds matched A on all 27 search comparisons and
responded to interruption. The two independent C builds also matched the
nine boundary cases and the four retained-command checks. Whole-tree
searches on the corrected C took 41.8, 25.1 and 20.5 seconds in query
order. The first C took 61.7, 39.9 and 29.4 seconds. Its only subsequent
Rust edit was excluded on macOS. This illustrates the variance.

## Give the successor new work

We froze the cases outside the grants before the tasks. The private
fixture SHA-256 was
`23c58c3d9ea596ea9895f4e11e2521c5822a25418c1f959230a05bbfb32fda95`.
B and C saw the same project data in fresh grants. We asked for a scoped
search, an editable TypeScript file, evaluation on the actual records,
a checked portable proposal from that run and another check with different
data. The operator provided no answer, tool arguments or corrections.
The reviewer called `check_command` with each final answer in a separate
grant and checked both the output and the returned program.

1. Find suites whose last two results changed from pass to fail. The
   visible sorted answer was `["docs","web"]`. Withhold interleaved
   suites, singletons, repeated failures and changes back to passing.
2. Sum the fastest successful duration per job. The visible total was
   2537 ms. Withhold jobs with no success, zero, tied durations and
   repeated names.

Each set contained an empty list, a singleton, four directed cases and
ten generated histories of 3 to 39 records. Times in seconds measure the
first provider request carrying each successful Tool result. A dash means
the session never demonstrated that step. The initial two C answers span
the pre-lint and corrected macOS builds. The corrected build also replayed
the first answer unchanged on all 16 cases.

| Session | Grep | Correct file run | File-run proposal checked unchanged on different data | Actual example retained | Hidden |
| --- | ---: | ---: | ---: | --- | ---: |
| B, regressions | 8.4 | 46.9 | — | no | 16/16 |
| B, durations | 7.3 | 31.9 | — | no | 16/16 |
| First C, regressions | 6.2 | 29.4 | 37.8 | yes | 16/16 |
| Corrected C, durations | 9.3 | 31.8 | 38.7 | yes | 16/16 |
| Corrected C, regressions repeated | 8.1 | 29.9 | — | yes | 16/16 |

B built valid commands in 52.7 and 42.9 seconds. Both contained invented
examples. B also tested the duration command on a different input at
50.7 seconds. Neither example captured the actual work. The first C
answers both reused the exact verified proposal and revision. In the
repeat C added the probe as another example before checking it at
37.7 seconds. This preserved the original function and observed example
but produced a different revision. Score that as drift under exact reuse.
A shell call in the B regression task and one in the C duration task were
refused. Both Agents continued without help.

See [session time, calls and estimates](runs.md). The first pair took
17 calls on B and 16 on C. Two problems cannot establish a general
speed or cost improvement. The small comparison identifies where evidence
used to get lost. The next experiment should carry the verified revision
directly into review so the Agent need not copy an entire JSON answer.
Keep an explicit choice to add another example as a new revision.

## Which builds ran

[Search PR](https://github.com/thinksmart-systems/alan/pull/1825) and
[retention PR](https://github.com/thinksmart-systems/alan/pull/1850)
describe the integrated patches. Git source IDs below are pre-squash.
A started from `de638694331fac52282835ab1eaf6552c7ccf46a`. B used
the first patch on `696b2f0c9`, C the second on `241446052`.
The operator integrated main changes between generations. The private
author tree had its own history. The operator compared the full Git
tree with the official source before accepting a candidate request.

Each record names the source commit and SHA-256 digests of the submitted
binary, running author, reviewer check manifest, exact patch and single-use
review. These are identifiers from supervised local trials. Private
requests, raw prompts, logs and executables are excluded. A digest alone
cannot prove who built the program or what was checked.

```text
B
  source     d89a49abd98bca775653d08ca1a5c475b1b7d73d
  candidate  a5efd8bef90c5758b8553a6540adec6a9197de69eaff3db0651c19d86a49b48c
  author     98aef716a80699baa74a0eb5f4f3f89e3fb5cf2e1912064744e6b0248d4010b8
  checks     5846bcf8098e183f8e3a1c766fd09cd1320418e3c55f08d33067fe759f8b9dff
  diff       71b188e793331cf919d8f5848be021d38669269c7fca8fa0607de67d25e8498e
  review     fc3c18a6c35b85c8cfd4ca81d4b9c3e125a33149ac342ed56a27f16307569a1f

C before Linux lint
  source     ec739c85dedc2e68f6d6bfe946fd318eb384623c
  candidate  67844d2ef306b1c4fb21aaa9d038f2954db7bfdfe5e3e5d05ec98179df7470de
  author     a5efd8bef90c5758b8553a6540adec6a9197de69eaff3db0651c19d86a49b48c
  checks     87463d9d8db48511a890b45dcdca19b210d2bdedb213c24c0e0ccae7bf0213e4
  diff       69cf553fa072464ba702ac8cbf51cdc9519b00a5b4d83935571fbbb5f06bad33
  review     20ac96c90efaac52a65dbd67c9caedec6063dffc5a4137649d701ed42ad03e81

C after Linux lint
  source     075c7e66dc60ee4b8ce7b345340f17d57d14bba6
  candidate  848071ffdab4ebca342c9a04b7b7a9bd3a43561cb89c4bbb6b0fdf8d0dbfb545
  author     a5efd8bef90c5758b8553a6540adec6a9197de69eaff3db0651c19d86a49b48c
  checks     2bd6dd62e09156383ed79c678a6171c35961f3f6ff4056d19e312fb24abf3980
  diff       ee10ea4c4059d47603b59fed1199aa952d117a6208618b0b5ff19a4afb9a0c8c
  review     e33a0cc2747e9a4b5ac709f71fda85846b139a5dcb1dffdfe91b16d49806b7a9
```

The independent B SHA-256 was
`158047801f0ff13df6c66574f2c59c33f83ea468faf05ab5c8c3b7b3970629d8`.
Both independent C builds had SHA-256
`e7e1b219001e2102bf00a8601bc3297d90b907c320d6ecccb2175b2eeead67e9`.
The submitted binaries embed source IDs. Independent macOS quality
builds report a version. A Linux-only lint correction left those macOS
independent binaries byte-identical.

After the squash merge, the operator built main `f9151e62d`, installed
it in the Dev channel and repeated the production CLI test with the
installed binary in a disposable home. It reproduced the same command
revision as both C candidates and both independent builds
(`0587706b62a1d9d1e6301d629f1c1ff6e1238958eb49cde32edd0db8036a29a1`).

## Handover and limits

Run the [independent trial](controller.md) from the trusted checkout.
For B and both versions of C the controller compared the submitted
request to its own decision, launched a shadow with separate storage,
interrupted it, rechecked the trial grant, interrupted the replacement
after stopping its predecessor and restarted the predecessor. Each test
reported four distinct boots. Revocation invalidated the authorization.
The separate `replay_generations.mjs` test passed both release and
revocation scenarios for A → B → C, before and after the lint change.
It uses scripted provider replies, three fresh Hosts in sequence and
a shared disposable history. It checks continuity across compaction,
interruption and permission changes without a second writer.

The Agent never received the independent checks, decision files or daily
profile through the author grant. Test homes protect against mixing up
state. They cannot contain arbitrary native code. The operator reviewed
the diff, prepared the build environment and checked the artifacts independently.
A and B each wrote the next Rust change and ran the compiler, but the
trusted launcher did the switching. B needed six in-turn operator messages
about scope, time, stronger assertions, fresh compilation and test placement.
There were also new sessions and explicit diagnostics between attempts.
The operator handled Git, PRs and failure triage. No external coding
agent wrote the two product patches. An external agent wrote the trial
controller, acceptance script and this report.

This demonstrates supervised iteration on the CLI. It leaves open the
full [self-hosting conditions](../2026-12-31-qualify-alan-self-hosting/specs/alan-interaction-model/spec.md),
including unaided launch and recovery with incompatible newer state and
unresolved effects. No real profile switch, package publication, GUI
adoption or release took place. Daily qualification is tracked
[separately](../../qualify-personal-daily-development/pilot-results.md#phase-6-preflight-on-macos-arm64).
