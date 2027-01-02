# Live programming trial on macOS arm64

## What a person can do

1. Ask for a pure calculation with a checked result. For a Code Mode file the Agent must explicitly choose `keep_command`. A checked `check_command` build is another source. Ordinary tool output and text cannot prove a program ran.
2. Open the command next to the answer or on Tape. The Action number disambiguates parallel calls. The source of truth is the complete bounded Action output, including the revision. The chat can stay in plain language.
3. Read the original input, output, implementation and examples. Edit a TypeScript function or typed Rust entry. Compare replays the original calculation before checking the change on the same data. Changing a result deliberately requires entering the expected value. Another failing example still blocks acceptance. A historical program with missing input is read-only.
4. Use the change in the open calculation. Undo restores the previous version. Closing leaves the work and its original evidence intact. Neither action repeats an external tool call.
5. To keep a checked version, save a named copy. Reopen it through Quick Open. Supply a fresh value and run it. A copy pins its source and examples on this device. It receives no project handle. The most recent save can be undone. Use the same editor on the new result.

The editable unit is a supported entry function. This does not hot-patch the source file, automatically update other consumers or edit arbitrary native controls. New input and expected values currently use JSON values. No one has to copy a serialized program between chat and the editor. Previously bound programs and the explicit source editor remain readable.

## Evidence

Operated runtime: Alan Dev 0.1.15 (`f9151e62d`) through its own MCP connection and a synthetic-only directory. GUI development builds used NSH component events. The default running Host was reused. Its process came from the installed Alan app (bundle 0.1.16, ec57cf9). The installation was left intact. The installed tool predates the extra input field for checked Rust commands. Its returned example differed from the actual argument and cannot serve as the historical input. The updated tool records that argument alongside the check result.

| Stage | Model generation | Input / cached / output tokens | Outcome |
| --- | ---: | ---: | --- |
| Build result pilot | 7.719 s | 18,974 / 8,960 / 206 | One retained evaluation of an existing TS file. Prose identified the regression. The Action preview was truncated and the complete output recovered the program. |
| Notes exercise | 25.949 s | 58,883 / 43,264 / 2,259 | The Agent wrote Rust. The first request had the wrong shape. After discovery, the build failed with a function named after the command. No verified answer. |
| Notes recovery | 8.197 s | 42,231 / 40,704 / 466 | A human-equivalent hint specified the required Rust entry name. Alan rewrote the file and checked its example and a different input. The result was 2. Count as assisted. |
| Previously unseen pulses | 8.331 s | 45,462 / 43,776 / 453 | Alan wrote TS and checked it in one attempt. It reported the result in prose. No program transcription, answer hints, correction or custom host branch. |

The trials shared one synthetic session. The blind unit was one new task with 28 withheld input/output pairs. Generation times are provider counters and exclude the desktop and queue. A prior MCP connection ended when its Host exited. Its unconfirmed submission was not counted or replayed.

The pulse task discards zero readings and sums maximal runs of the same sign. The hidden inputs included empty, all-zero and negative cases, repeated signs separated by zero and 23 generated sequences. They were prepared outside the mounted directory after freezing the host and before the request. The held-out file had SHA-256 `a796e0687e07c29626904426676c9756518a8e66ae67ae024b1bf5be6360e93f`. The real Action supplied revision `b0e1496e8f5f7dcb644fff17b36c45718ffeb31628b5314d8b4a167468169cc9`. In the first independent replay, pinning, reopening and reproducing the observed value took 550 ms. All 28 hidden cases passed and undo restored the prior library. This measures a single unfamiliar calculation. It does not estimate general first-attempt success.

## Desktop event checks

The native NSH test changed the entry function and the expected result on the observed input. Compare produced the first visible difference in 584 ms in the first passing run and 446 ms in a repeat run. These numbers include local validation, measured from the first edit event. They exclude model latency and user think time. A simulated Agent could not accept the change. The person could adopt and undo it. No save was required.

Another test saved a checked function from project A, reopened the library, found the command through Quick Open in project B, clicked it and entered four values. It returned 4 even though the original input had two values. Undoing the save removed the copy from the reopened library. The retained program stores examples. It is not a grant for either project.

An earlier J6 run caught a regression when an explicit editor request received a matching final answer. A checked Action now takes precedence. Unverified source is offered only through the existing matching request. Closing the temporary trial drops that selection without discarding a pending edit. The same regression test now passes.

## Isolated view experiment

The probe runs upstream NSH with native nshs, empty declared and granted capabilities, no calls or posts and synthetic host events. The selected identifier held outside the component survived a filter change. Component-local state reset. New data made the selection visible again. A new handler changed the selection, and source restoration succeeded. Debug cold build through initial operations took 8.94 s and warm replacement through operations took 9.29 s in a repeat run. The Rust dependency build was separate. These are host timings, not a frame rate or a packaged GUI benchmark.

The SDK experiment used NSH 0.12.0 nightly `04b9466` and nsh-ui-sdk `71b9c7f`. Unmodified listbox navigation skipped a disabled action. The original selection helper failed the native type checker on readonly arrays. With two temporary array copies, the same component passed for build jobs and notes, including hidden, missing and ambiguous identities. No upstream source or product dependency was replaced. Do not ship the temporary adapter as a guest runtime.

## Repeating the checks

- In the GUI workspace run `cargo test --locked -p alan-gui --lib -- live_trial checked_output current_binding_and live_changes_from_the_action --include-ignored --test-threads=1` with macOS rustup stable and the wasm32-unknown-unknown target.
- To score a fresh synthetic sample, set `ALAN_LIVE_EVIDENCE` to an isolated directory containing the Action's original `name`, `status`, `result`, `output` files and an independent `held.json` array of argument/expectation pairs. Run `cargo test --locked -p alan-gui --lib live_held_out -- --ignored --nocapture`. Never use a real user transcript as a fixture.
- From the repository run `sh scripts/harness/live_ui/verify.sh swap` with a warm Cargo cache. It verifies the upstream source digest, resolves an isolated offline lock and reports its hash. The measured run used Rust 1.101.0 and lock digest `c86fa60d347e1bb4d148cb669b3881ef3c6af5407940d6da4264fe5b4393f163`. Set `NSH_ARCHIVE` to a local archive to avoid fetching it.
- With the compatible CLI set `NSH` to its absolute path and run `sh scripts/harness/live_ui/verify.sh sdk`. Set `SDK_SRC` to an existing SDK checkout to avoid fetching the three pinned behavior files.

## Coverage and recovery

The first integration run at `5ceb805df` passed J6. The combined changes were verified again on the rebased P1 head `100b372de`. The two J6 checks passed on macOS arm64. The cross-platform MCP probe ran in 15.9 seconds and the companion GUI check in 249.2 seconds. This is a compiled development test. Installed-app visual acceptance and daily release promotion remain separate.

- 660 GUI tests passed and 14 were skipped by the default runner. The ten targeted checks, including the sandboxed Rust and held-out replay checks, were also run explicitly. These counts overlap. On the P1 head the first visible difference took 904 ms. Pinning and reopening took 648 ms. These individual runs are not a latency guarantee.
- 1,266 affected workspace tests passed and 11 were skipped before the subsequent GUI-only fixes. Both corpus replay tests, five Quint specifications and 48 harness tests passed. No claim of testing every platform.
- The comparison, explicit run on new input, retained command, Quick Open and stale writer checks use synthetic work. An evaluation requires a completed supported invocation with complete evidence in the recent Actions. A manual source proposal has no authority as historical evidence.
- One earlier concurrent run failed in the shipped-command test after its synthetic data outlived the twelve-second freshness window. The fixture now takes a fresh observation immediately before comparison. The same test passed at normal concurrency in 12.2 seconds with the product expiry unchanged.
- A failed or abandoned change leaves the current result intact. Close the calculation to drop its transient version. Use Undo before closing to restore the previous version. Undo save restores the preceding library if the generation is still current. Remove detaches one saved copy. Keep the last working application and its data available when evaluating an upgrade.

## Delivery record

- [Plan and roadmap](https://github.com/thinksmart-systems/alan/pull/1862) landed at `ae8df208a`.
- [Checked Actions, trial editor and desktop bindings](https://github.com/thinksmart-systems/alan/pull/1864) landed at `8d2cb1b64`. Fourteen checks succeeded and four were skipped. Codex reviewed `fb1292649`.
- [Pinned copies, cross-project input and isolated view checks](https://github.com/thinksmart-systems/alan/pull/1867) landed at `b5341d847`. Codex reviewed `100b372de`. Eleven checks succeeded and four were skipped. Only the [desktop product job](https://github.com/thinksmart-systems/alan/actions/runs/53275698498/job/164986726010) was still queued for a macOS runner at merge. The local J6 receipt above covers this commit. The queued job is excluded from the pass count.

Neither implementation had outstanding review threads at merge. No user installation was replaced. Actual model work used a temporary synthetic mount and a separate controlled process. That process was stopped and its temporary grant revoked.
