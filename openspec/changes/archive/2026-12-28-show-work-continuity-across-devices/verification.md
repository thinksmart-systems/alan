# Work continuity verification

The acceptance unit is a device returning to a specific Workstream. A passing
component trial cannot substitute for a completed device journey. The
[roadmap](roadmap.md) describes the target journey and the product boundary.

## Evidence and authority

| Question | Evidence in this change | Negative control |
| --- | --- | --- |
| What happened? | Current Machine activity, action states and most recent action receipt, recorded conversation, direct recovery source | A model message never sets an artifact verdict. A recovered Process has its own counters. |
| What remains? | Host boot and PID, runtime backend, current project mount count, recording and project fingerprint when available | Same name and same PID after a reboot do not establish identity. A mount count does not establish file contents. |
| What still holds? | Owner goal revision and historical check, current grant revision, bounded comparison of all declared artifact bytes | Failed, changed, inaccessible and incomplete evidence cannot yield a current pass. A matching hash does not say anything about undeclared dependencies or external effects. |
| What needs a decision? | Pending IDs and independently read request cards, boot/PID/request/version token, original response and status files | A paused turn alone is insufficient. An incomplete list cannot prove zero. A lost response does not authorize another write. |

Each projection covers one Process. The
Workstation manager reports a local disk switch separately. No remote VM
generation is inferred from the Host boot. Only authorized live sessions
provide a current observation. Offline cards label previous observations.
An inactive scoped catalog entry is historical and has no current approvals.

## Reproduction

Run in the isolated Alan checkout. All model responses below are scripted.
Use a disposable output directory for each commit-gap run.

- `cargo test --locked -p alan-os-host --lib workstation_vm` covers the managed volume, simulated substrate, lock and restart cases. The parent tests execute ignored child helpers in separate processes.
- `cargo test --locked -p alan-os-host --test single_instance_host` exercises the real Host command plane and aP. Check the selected source, different new recording, unchanged sibling and Root, and refusal after scope changes.
- `cargo test --locked -p alan-agentfs -p alan-agent-protocol` includes a race between two transports, changed request fields, mismatched observations and a lost acknowledgment.
- `cargo test --locked -p alan-service-manager --lib goal_evidence` changes two files and compares a passing receipt, rollback, a failed check and repair. This uses an in-memory aP tree.
- `cargo build --locked -p alan --bin alan`, then `python3 -B scripts/harness/commit_gap.py <alan-binary> <new-output> reconcile` on macOS. The fixture kills its isolated controller after a mock commit and checks recovery in another boot.
- Run `cargo test --locked --lib` in both `apps/alan-gui` and `apps/alan-ios`. Run `just product-gate` at the repository root for desktop product coverage. Inspect the revision and dirty flag in `target/harness/product/report.json`.

## Observations on 2026-12-28

- The disk child exits at preparation, first rename, activation and retirement across rollback, reset and reset with purge, plus the authorized snapshot rename during purge. The first-rename trial interrupts recovery again. Each combination is reopened twice and checks image bytes, files, retention and an unrelated Host marker.
- Linux supplemental trial on arm64 Ubuntu 24.04, overlayfs, network disabled. Cross-compiled the disk module, child tests and the production state and generation helpers in a disposable harness. Both parent tests passed, including 13 interruption combinations. This is filesystem coverage only. No guest ran in that harness. The later CI trial below exercised KVM.
- The first commit-gap attempts stopped before dispatch due to a long Darwin socket path and an implicit dependency on an already running Host. After selecting a short disposable home and isolated MCP ownership the checked-in trial completed. One external commit, one forced exit, unknown outcome visible on recovery, one read-only reconciliation action, zero duplicate commits, no target rewrite. Four scripted provider calls and 28 fixture tokens for the entire task, no paid calls. This exercise measures isolated recovery.

## Qualification boundary

Keep the physical Mac, paired remote Mac, iPhone Wi-Fi, iPhone cellular,
Apple Container and KVM trials separate. Only the Linux CI trial booted a guest. No physical
device pair was qualified. Unrun journeys have no measured first-view latency,
decision error rate or rescue rate. They remain in scope for qualification.

## Local product and regression results

The first passing clean product build at `fc8863d0c` passed all eight product-gate stages.
It used a new isolated Alan Dev profile, a durable canonical Host for launch,
and a loopback scripted provider. The desktop fixture recorded two turns with
the same prompt in separate sessions and continued the earlier one twice
through the desktop handler. It observed one new recording with the selected
direct source and one restored prompt and reply, with the primary Root intact.
The fixture measured 228 ms from opening the foreground session to reading
the resumed summary on this one local run. Setup used three foreground model
turns including the initial launch probe. Recovery used zero. The three
behavior controls (access, denial and source) used two scripted calls each.
No physical touch, remote network latency or manual visual inspection was scored.

The initial ephemeral Host fixture failed before reading a recovery receipt.
The corrected durable run above is a separate trial. A separate socket test
drops a continuation reply and verifies that only a read-only lookup follows
with the same request ID and selection. An explicit unsupported response
causes no fresh launch. These cases do not measure device-level success rates.

| Local coverage | Observed result |
| --- | --- |
| Desktop and iOS library tests | 456 and 112 passed. Three desktop fixture entry points run separately in the product gate. |
| iOS device architecture | Locked offline library check passed for aarch64-apple-ios. No device install. |
| Workstation | 32 passed on macOS, two ignored helper entry points. The portable disk subset also passed on Linux. |
| Host and remote access | 5 single-instance, 10 remote transport, 1 paired Iroh lifecycle and 13 service lease tests passed. A live Host served the same boot and Process before and after a QUIC reconnect. After revocation the old observation was inaccessible. |
| Classification and decisions | AgentFS and protocol suites passed. Two competing transports, one settlement, zero accepted stale answers in the changed-prompt case. A paused state alone does not establish a request. |
| Artifacts | CLI recheck in a new Process and the two-artifact comparison passed. Zero false current passes observed in those controls. |
| Local validation | Six static gates, 93 OpenSpec items, 23 strict changes, five Quint models and 17 Python harness checks passed. The existing models cover regressions. Filesystem recovery is exercised separately. |

The independent trials cover individual boundaries. No single physical
journey combined all of them. The remote test used two local endpoints with
relays disabled. The goal fixture and disk rollback fixture were separate.
No unplanned manual rescue was needed in the completed local product run.

The repository quality gate passed, including 15 static and script suites,
workspace and minimal CLI Clippy, documentation, the standalone CLI and
distribution tests. Cargo reported an unused manifest dependency in
`alan-guest-mount` and a Darwin compact-unwind size warning for the debug CLI.
Neither warning was suppressed. The PR table below records remote CI and review separately.

## Integrated return trials

The mounted desktop test sends a press to the selected history row and two
presses to its Continue control. The baseline at `6d99ed73d` discarded the
selection at `launch_independent_in`. The regression reads the resulting
source receipt from the new Agent. The clean product build at `83a0b3efd`
passed all eight stages. Opening a foreground session through observing
the selected summary took 280 ms, with three setup turns and zero recovery
turns. This was an NSH event test and real Host, without physical pointer
input. An independent desktop suite with a running canonical Host exposed
a focus change while attaching Memory. After making both utility attach
paths non-focusing, 457 desktop tests passed. The three product fixture
entry points run separately. The iOS suite passed 115 tests on the updated
baseline and compiled for aarch64-apple-ios.

The offline CLI trial `python3 -B scripts/harness/workstation_cli.py <binary>`
selected apple_container on arm64 macOS with the backend unavailable. APFS
used clonefile. Both interrupted layouts were observed with read-only
status, then recovered through a snapshot command in a fresh CLI process
twice. The retained snapshot count was five and the purged count was zero.
The harness constructed the two boundary layouts. The disk child tests
supply the independent abrupt-exit coverage.

Run `python3 -B scripts/harness/commit_gap.py <binary> <new-output> reconcile --continuity`
with the offline CLI. Two same-name project directories have separate saved
grants and explicit project bindings. The first setup attempt omitted the
bindings and exposed shared Root history. A second attempted an unsupported
goal submission on isolated MCP. The final trial uses independent owner CLI
checks. Project grants alone do not create a bound history namespace.

| Measured boundary | Result |
| --- | --- |
| Three consecutive isolated Host returns | 3/3 completed. First boot-bound observation in 1,270, 446 and 591 ms after start. Median 591 ms. |
| Lost external reply | 3/3 displayed the unknown effect after PID reuse. One mock ledger write and one read-only reconciliation per run, zero duplicates. |
| Unverified model claims | 0/3 false owner passes. A two-file check passed on B, failed on A, and passed after repair. |
| Decisions | Three original requests, two competing CLI transports per request, three settlements, zero extra accepted responses. The clients reconciled by rereading status. |
| Cost and intervention | Seven scripted calls and 49 fixture tokens per full trial. Zero view calls, paid calls or unplanned interventions during completed trials. |
| Additional run with explicit generation and reused-PID assertions | Passed, 1,485 ms. One additional earlier smoke scenario completed but its outer reporting command failed. Both setup failures above remain incomplete. |

The combined fixture restores project input bytes explicitly. A separate
CLI trial covers actual disk replacement. The Root card has no delegated
owner goal, so it must never infer a current pass from the assistant. The
owner CLI supplies the check. Neither result establishes physical device
handoff. Timing starts at the isolated start request and excludes human
reading time. These figures describe local checks, not an overall device
success rate.


## Follow-up after the first CI runs

Two Linux jobs observed a request before publication was complete. One
read an empty prompt and one replied while the owner was still writing
options. The engine now commits the whole record when closing its owner
descriptor. A deterministic test inspects the request on partial write,
truncation, complete write and close. The integrated AgentFS suite passed
97 tests, with 24 engine context tests and 77 namespace tests. Both
originally failing tests passed together 15 consecutive times locally.

On the integrated build at `44b55b908`, a further isolated two-project
commit-gap trial completed in 7,909 ms. The first view took 324 ms and
required no provider call. It showed the uncertain effect after PID reuse.
The two clients produced one effective response, no duplicate and no
rescue. The full trial used seven scripted calls and 49 fixture tokens.

The [Linux Guest job](https://github.com/thinksmart-systems/alan/actions/runs/52238023381/job/161540775478)
passed on the disk PR at `34d156a1a`. Earlier attempts stopped on a
libkrun build without block devices and then BusyBox dispatch under an
unsupported applet name. After both corrections, the child-exit regression
passed on Btrfs. The CLI ran with `--boot`, backend `libkrun_kvm` and
`linux_ficlone` backing. Both staged layouts passed two real boots and
stops each. Snapshot retention was five before explicit purge and zero
afterwards. This covers offline guests with no projected Host directory.


## Merged implementation

CI and Codex review completed for each head below. All review threads
were resolved. Jobs cancelled before assignment to a macOS runner were
rerun. A cancelled attempt does not count as a completed test.

| PR | Scope | Reviewed head | Squash commit |
| --- | --- | --- | --- |
| [#1638](https://github.com/thinksmart-systems/alan/pull/1638) | Plan | `1fea896ce` | `7ed7fcabf` |
| [#1639](https://github.com/thinksmart-systems/alan/pull/1639) | Workstation | `34d156a1a` | `89c5b3e77` |
| [#1640](https://github.com/thinksmart-systems/alan/pull/1640) | Shared evidence and request publication | `dcb6d9696` | `e8ce91e16` |
| [#1641](https://github.com/thinksmart-systems/alan/pull/1641) | Host | `87e6ba917` | `660c2322d` |
| [#1642](https://github.com/thinksmart-systems/alan/pull/1642) | Desktop details | `2afa6f8c3` | `08230d283` |
| [#1643](https://github.com/thinksmart-systems/alan/pull/1643) | Desktop continuation | `27c5f2e75` | `1b86fdc65` |
| [#1644](https://github.com/thinksmart-systems/alan/pull/1644) | iOS | `5a73ac07c` | `445bd34ef` |
| [#1645](https://github.com/thinksmart-systems/alan/pull/1645) | Two-project evaluation | `e1e711dea` | `6f13acf64` |

The [desktop product job](https://github.com/thinksmart-systems/alan/actions/runs/52292082906/job/161717986676)
on `27c5f2e75` passed all eight stages. The history test includes a saved
second directory and two presses on Continue. The report shows 346 ms from
the foreground session to the summary and zero model turns on recovery.
The [Ubuntu suite](https://github.com/thinksmart-systems/alan/actions/runs/52292082906/job/161717986148)
passed 5,548 tests and skipped 22. Local `just verify-fast origin/main`
passed 454 desktop checks on this revision. The three separate product
entry points ran in the desktop job.

Review prompted four further controls.

- A recording keeps its scope marker when the discovery index is evicted.
  The Host test empties the index before lookup. Five single-instance tests,
  14 history discovery tests and 32 Workstation tests passed locally.
- The client keeps the original request ID during uncertain continuation.
  Only a verified receipt or a definite refusal from the same Host releases
  the ID. Saved grant IDs are checked again before opening.
- A mounted NSH regression first reproduced an empty composer after a focus
  change. Restoration and Quit now use the composer owner. The test checks
  both the saved draft during transfer and the text after transfer.
- The real Host binds the observation before serving the Agent. The paired
  Iroh test reads the file across a reconnect and checks device revocation.

## Remaining device qualification

No physical Mac-to-iPhone race, biometric challenge, Wi-Fi to cellular
transition, remote second Mac or Apple Container guest was measured.
Tasks 2.2 and 3.1 remain open for these device runs. The request race and
reply-loss tests exercise separate software boundaries. Do not interpret
local trial timings or counts as device success rates. No paid model or
live third-party write was needed for the return trials.

Operated runtime: arm64 macOS, isolated Alan Dev, CLI, Host, scripted
provider and two local Iroh endpoints. iOS Rust library and arm64 target
check only. Linux disk harness and GitHub Actions Linux KVM guest.
