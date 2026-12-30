# Local P3 evaluation

The goal is to keep coordination with the Root Agent and let reviewers inspect authorized original evidence. The workload uses temporary System Stores and real Host processes on an Apple Silicon Mac. Provider requests go to deterministic loopback scripts. The scripted roles force specific claims, counterclaims and actions. These checks measure routing, isolation and the information available to a decision maker. They do not measure independent model judgment.

## Reproduction

Use a clean checkout on macOS with a desktop login, the repository toolchains, `cargo-nextest` and the release history. Run the build-heavy checks serially. The self-eval clock includes compiling both snapshots.

```sh
just openspec-check
just formal-check
just quality
# Isolate the CLI and test executables from concurrent builds in other worktrees.
run=$(mktemp -d "$PWD/target/p3-check.XXXXXX")
node scripts/build_artifacts.mjs run --purpose task --target-dir "$run/cargo-target" \
    --evidence-dir "$run/evidence" -- bash -eu -c '
just verify-fast a93a19a2f
cargo test --locked --offline -p alan-agent-engine --lib -- project_startup:: subagent_tool::multiagent_contract_tests:: first_ledger_read_waits_for_publication --nocapture --test-threads=1
cargo test --locked --offline -p alan --test workstream_memory_host --test async_workstreams_integration_test -- --nocapture --test-threads=1
for trial in 1 2 3 4 5
do
    cargo test --locked --offline -p alan --test workstream_memory_host -- coordination:: --nocapture
    cargo test --locked --offline -p alan-service-manager --lib -- cron_and_client_contend_across_processes
done
'
cat "$run/evidence/build.log"
NSH_AGENT_BACKGROUND=1 just product-gate
just self-eval-ci
```

## What to observe

- In the [pressure fixture](../../../crates/agent-engine/src/runtime/project_startup_tests.rs), check 100 stream rows, 100 digests and 100 async attempts. Include long CJK and escaped text. Check that the paused stream, warning and failed attempt survive, omissions are visible and the three original sets are intact. A broken or missing index with remaining stream records, stale binding or damaged Inbox cannot imply zero work.
- In the [delegation tests](../../../crates/agent-engine/src/runtime/subagent_tool/multiagent_contract_tests), verify the owner objective, revision, evidence and taint reach the reviewer. Private checks stay hidden. Missing, stale, expired, oversized and inaccessible evidence cannot become a successful handoff. A role name, edited launch or reused authorization cannot mint a Worker.
- In the [Host test](../../../crates/alan/tests/workstream_memory_host/coordination.rs), hold two concurrent Workers until Root answers an unrelated question. In one stream, deliberately claim success although the last line of the original says case 7 failed. Require the verifier to receive that full output by run ID. The coordinator reports a blocker. Root sees the coordinator’s receipt and verdict without either Worker transcript. Check idle checkpoints. In a second run reject a request to write, terminate one coordinator and confirm its Worker exits while the other stream finishes.
- In the [desktop journey](../../../apps/alan-gui/src/desktop/product_gate/attention.rs), answer two requests from Monitor. Present two more with the same title in the Root Agent conversation. Verify the displayed project and Agent, count again after another observation, approve one and reject the other. Inspect Host receipts, the draft, tile and Tape. [Companion tests](../../../apps/alan-gui/src/activity.rs) also cover insufficient observations, unrelated or rebound owners and replacement requests.
- Read `target/harness/product/report.json` and `target/harness/self_eval/run.*/profile_regression_report.json`. The general promotion suite covers side-effect deduplication and recovery boundaries. Use the Host and GUI tests above for P3-specific evidence.

## Limits

The 200 ms quiet window tests immediate follow-up behavior. Background memory maintenance from a prior user turn counts separately. The GUI exercises the native NSH tree, control events and isolated Host, plus a separate native application launch. Pixel-level appearance, physical pointer input, long-term interruption rates and real-provider decisions remain unmeasured. Cross-boot decisions and project data federation remain outside this change. Updating a project grant reference changes the scoped resume fingerprint. An older checkpoint without that reference can require a new session.

## Measurements

The code snapshot is `0acb178d768754cf44252e1ec0c2174b2a3245ab`, including main through [#1685](https://github.com/thinksmart-systems/alan/pull/1685). The GUI keeps the cached frame available for reading while awaiting the current focus epoch. No pending answer may follow another Host’s queue head during this interval.

| Check | Observations |
| --- | --- |
| Engine | 14 focused tests passed, including first publication. The pressure fixture rendered 9,610 bytes across three sections before joining separators. It retained 4 of 100 Ledger rows, 2 of 100 Inbox rows and 8 of 100 dispatches, including all three exceptions. |
| Real Host | All eight tests in the two integration binaries passed, including a loopback transport negative control. Coverage includes authorized and denied reads after restart, switching independent sessions within one boot and rebinding the grant for the same project key. |
| Two completed streams | 5/5 repetitions passed. Each used 12 script calls with tools and 3 maintenance calls. |
| Cancel one stream | 5/5 repetitions passed. Each used 14 script calls with tools and 4 maintenance calls, including cancellation and a denied write attempt. |
| Quiet checkpoints | Zero new calls in 10 observed intervals. The scripted verifier saw the contradictory last line in all 10 runs and each Root prompt excluded the raw Worker markers. |
| Desktop | 517 passed. All four separately gated desktop cases passed in the macOS product gate. |
| Native product gate | All nine stages passed on the clean code snapshot. The live Host recorded 4/4 correct decisions, two from Monitor and two from the Root Agent. Re-observing the two same-title requests added zero cards. No requests were missed. The active tile, conversation draft and Tape hash were unchanged. The journey used eight decision calls and fifteen calls in total. |
| Changed Rust packages | 4,361 passed across six packages, 16 skipped. One test of advice publication ran slowly (60.7 s) and passed. |
| Promotion suite | Against release `5fa10f20e86fff235dbe15b9551c7e338f267206`, both profiles passed 2/2, recovered 100% and recorded zero boundary violations. Total baseline 155 s, candidate 140 s (−9.68%). All seven checks passed at the original thresholds. |

The local specification checks passed 98 items, 28 strict change validations and five Quint models. The changed-package checks used the commands selected by `verify-fast`, with `--no-fail-fast` for nextest on the rerun. The quality gate passed during development. The final Host fixture has an additional transport test after the 4,361-test run. The changed test binary received its own Clippy check and isolated run. The separate terminal suite passed 651/651, also covered by the package run.

## Failures found during verification

- The existing evidence path could substitute a status summary when the original output had not been retained. The negative control now checks for a refusal before launch even if the status reports success.
- A first publication briefly exposes a stream before `ledger.json`. The original cross-process Cron test caught a read error in that interval. A reader that observes this combination now waits on the existing ledger lock and rechecks publication. The original Cron contention test passed five consecutive repetitions after the fix. The [regression](../../../crates/agent-engine/src/runtime/project_workstreams/tests.rs) also checks that a missing index after a crash prevents both reads and replacement writes.
- The two-Host navigation test exposed an unconditional reset of the answer draft. Visiting the selected owner now preserves the answer until the frame arrives. A changed review token discards it. A cached frame after a rapid A → B → A switch cannot authorize an answer.
- The first self-eval at `a991b8808` passed both behavioral scenarios and failed the 50% duration gate. The release took 219 s and the candidate 400 s (+82.65%) while other Rust builds were running. Build time is part of this measurement. It cannot isolate model or request latency.
- During the repeat after the publication fix, one cancellation trial failed in the loopback HTTP reader before a complete header was available. The original check did not distinguish a socket closed without sending bytes from a truncated header. The fixture now accepts only a clean close before the first byte as no request. It has separate negative controls for a partial header and a partial body. The repeated run uses that fixture.
- A later shared-target run failed both coordination cases. The linked CLI contained engine paths from other checkouts and lacked this change’s evidence guards. Exclude that build from qualification. The final Host run uses the clean candidate snapshot and an isolated target after the timed promotion run, checks for the new guards in the CLI and checks that the CLI and test executable remain unchanged across trials.

## Verification after integrating the Host roster

The earlier commit IDs identify local experiments. To reproduce on the merged branches, use this change's checkout with the commands above and compare against `897434493` for the affected packages. The candidate combined the changes from #1699, #1700 and #1701 with this test slice on top of #1690. The focused Agent can also appear in the Host roster. A stale request there must not revive a resolved decision.

The isolated build passed 4,368 tests in six Rust packages and 518 desktop tests. The selection skipped 16 and 4 respectively. Both Host journeys passed another five repetitions each with zero additional calls at the ten quiet checkpoints. All nine native product stages passed. The Host recorded the correct four decisions in order, with eight decision calls and fifteen calls overall. These scripted observations do not measure the share of a user's work that can stay in the Root Agent conversation.

The first shared-directory run of this integration failed three Host cases. The test executable referenced the current checkout and the CLI embedded another checkout's engine and Host. Exclude that run. Use the disposable target above and confirm that both executables belong to the candidate before interpreting failures.
