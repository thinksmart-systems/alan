# Execution and delivery evidence for #1824

The following are scoped observations from separate branches. They do not constitute a release qualification. Counts overlap.

## Execution

- #1839 at `b807bdcae` passed 12 selected cases with the simulated VM substrate, mock provider and real aP Process entry. The child's backend, parent's last command, Action evidence, nonzero exit, refusal, cancellation, expiry and replay were exercised. Doctor uses a capability fixture. Per-workflow last backend and process-wide latest profile build duration are independent observations. A real VM and visual checks are separate.
- #1840 at `84e0ce54a` passed 23 engine tests, including the eight Linux logic tests below. Under Seatbelt, offline Cargo check and test from a workspace member produced real compiler artifacts under the workspace target or the selected output root. A read-only mount refused execution. pnpm 12.29.0 resolved its temporary store. sccache 0.23.0 returned its version. A missing wrapper failed explicitly. A supplemental Seatbelt fixture with an empty home installed a local file dependency offline, rejected an uncached dependency, and observed missing pnpm and sccache. No online install or daemon cache hit was tested.
- At `480db253c` all 97 command classification cases passed in a directly compiled test binary. A version option followed by a pnpm subcommand remains unknown. Cases include env, global options, line continuations, compound and nested commands. Tools no longer duplicates shell continuation handling or Git subcommand location. The parser locates arguments while the policy and observation owners make their own decisions. The actual network controls are in the [Host results](../align-host-file-access/evidence.md).
- #1841 at `a64874bd2` passed eight logic cases on macOS for backend selection, unavailability, fallback and caching the kernel probes. Each command still performs its own authorization and preparation. `scripts/qualify-linux-native.sh` requires a disposable Linux runner, explicit Rust and Git fixtures, actual effects and matching doctor evidence. Linux native qualification and AlanOS boot remain unverified.

### #1839 client evidence

The test fixture at `b5f0da9c1` uses the bytes read through the simulated VM's root-agent Process file. Two captures matched SHA-256 `613655775df540e8ec5c9ad64fd0095d72e7aa7ea4d6a269601a43d843c73798`. The GUI session snapshot and TUI diagnostics consumed this evidence through aP. Both showed Required = sandbox, Actual = simulated, Workspace = persistent VM and Guest aP = none. Selecting a different Process removed the prior rows. This targeted check used the candidate TUI source and previously built GUI and Host libraries. It did not exercise a graphical window or a real VM.

## #1842 private workspaces

At `fad38174b` 26/26 cases ran on APFS. Cases cover linked detached Git, dirty and untracked files, ignored caches, non-Git inputs, forced fallback, independent commits, journal restart, same-size changes with preserved mtime, conflicts, cancellation and cleanup. No physical cross-device fallback or Linux FICLONE test ran on macOS.

`linked_workspace_abba` uses a fresh linked tree each time. A forces GitWorktree fallback. B selects NativeCow and its own Git state. Each cell reports clone time and total time to a successful offline Cargo check in microseconds. The retained cache totals 32 MiB in both fixtures. Round one ran with the suite. Round two reran just the measurement.

| Round | Files | A | B | B | A |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 287794 / 341554 | 226074 / 290858 | 333053 / 366624 | 345998 / 475044 |
| 1 | 2048 | 876093 / 969290 | 245231 / 278882 | 330373 / 378830 | 1388660 / 1418737 |
| 2 | 1 | 153047 / 186526 | 216045 / 263135 | 188595 / 220507 | 162183 / 203700 |
| 2 | 2048 | 1170699 / 1258008 | 256314 / 295691 | 560180 / 592069 | 952102 / 993340 |

For a single file, median time to usable was 272.6 ms for A and 277.0 ms for B. With 2,048 files it was 1125.7 ms for A and 337.3 ms for B. Logical per-file copy volume was 34,631,480–81 bytes for A and zero for B. Both hashed and packed 1,048,827 bytes each. The clone process reported 1,060,864 written bytes in both cases. This excludes child processes and does not measure physical device writes. APFS can also share data extents on ordinary file copies.

## Guest scope

| Issue | Exercised | Missing evidence |
| --- | --- | --- |
| #1843 | Musl helper cross-build and 4 Linux container tests with non-root UID/GID, no capabilities and no network. Includes 1,300 entries over aP, parallel reads, forget over 65,537 names and propagation of errors. | One real mount test ignored. No FUSE or KVM device on this host. |
| #1844 | CI guard, AlanOS and release script selections passed 9, 12 and 12 cases. Five workflows passed actionlint with the repository's queue exception. Four scripts passed shellcheck. A standalone amd64 Rust 1.96.0 package as the only read-only root in an isolated container ran 1/1 offline tests from an empty cache. | The pinned version has the separate archive check below. Apple Container, Alan’s Linux OCI and KVM backends, published release and booted AlanOS still need independent evidence. |

Workflows consume identical artifacts within a workflow run. Independent runs may use different runner packages. The private offline toolchain archive requires explicit provisioning into the project's Guest dependency store. It is not implicitly mounted from a developer home.

At `4e1b2ef59` the Guest check verifies the location and existence of the running test executable. A previous check for a fixed subdirectory rejected a successful Cargo 1.101.0 run. The corrected fixture passed, and both an empty test selection and redirected output failed as required. Ten workflow guard cases and one helper format test passed. The Linux jobs require actual execution counts. This fixture ran locally and cannot qualify a kernel mount or a delivered image.

### Pinned archive on the integration candidate

At `411ba7d71` the compiler, standard library and Cargo for x86_64-unknown-linux-gnu were verified against the local Rust distribution manifest for 1.101.0. A disposable Linux amd64 Bookworm builder ran without networking, elevated capabilities or access to a developer home. Both `rustc -vV` and `cargo --version` reported 1.101.0. The compiler commit was `4fe83d837d4fb63f0c49e9bf5c74ea07cb8ced25`.

`scripts/package-linux-guest-rust.sh` produced an archive with SHA-256 `6bf6ac9e008ae558018c6ece02eba3752452c8c5d3faeae370f889fe6dc7f4a0`. With that archive as the entire root filesystem, `scripts/test-guest-inputs.sh` compiled a fresh workspace with an empty Cargo cache and ran exactly one test. One passed, zero failed, zero ignored. The test executable actually ran under `target/debug/build/guest-probe/<id>/out/`. The root remained read-only, the network was disabled and the temporary image was removed. This local identity applies only to this build. It is independent of any CI or release artifact.

## #1847 integration record at `411ba7d71`

The earlier candidate was `411ba7d713a3a48a2463c3f1dc3f1304d762db2a`, tree `894537ef55cdfa09346cf71d81e79bd4d717e8f6`. It contains upstream `24144605250383ec018f383fdd4468856a04c609` with #1825 and #1826. Results on an earlier revision are labeled separately. Check the actual candidate SHA before reusing any result.

| Check | Observation |
| --- | --- |
| GitHub relations | 21 native children and 27 dependency edges verified against titles, bodies and labels. No child closed. |
| Fast and OpenSpec | Seven fast suites, 106 current specs and 35 active changes passed. |
| Formal | Five Quint specs passed type checking, traces and bounded safety simulation. Each model runs up to 1,000 samples of 50 steps. No exhaustive proof claimed. |
| Dependency and workflow checks | All four cargo-deny invocations passed. Existing warnings include yanked pin-project-lite and field-offset and an unused license exception. ShellCheck passed. Actionlint used the repository exception for the existing concurrency queue key. |
| Harness | 46 passed, zero skipped across Golden E2E guards, transport, scorecard and workflow tests. |
| Eval | Dry-run catalog size 12. Receipt reports zero tasks, zero cost and passed=false. No model score or comparable live baseline. |
| Earlier integrated Rust suites | At `c8f379da5`, 620 core tests passed with one skipped, and 3,406 service and application tests passed with 16 skipped. The latter includes the Iroh attachment and the revised package protocol fixture. |
| Coverage by issue | See [file lifetimes](../harden-ap-file-lifetimes/evidence.md), [Host](../align-host-file-access/evidence.md), [search](search-evidence.md), [Memory](../unify-mounted-memory-recall/evidence.md) and the execution sections above. |

The successful-read vocabulary remains compatible with the legacy fixture. Writers require the revised operation on both ends. A lost commit response cannot be retried automatically. Independent writers outside the filesystem protocol can still race the final replacement. Large memory queries and mount listings may hit their explicit limits.

Operated runtime: macOS arm64 and APFS, local direct and framed Rust fixtures, temporary Hosts and Stores, a local NFS mount, Seatbelt, Node.js, Quint, and isolated Linux containers. No real model turn or change to the installed application. The installed Alan Host was used for scoped development progress records only.


## #1843 interrupted reads at `7f5fb4e7c`

This test-only follow-up to `6a6486dd7` waits until the fixture receives a read before closing the attachment. A subsequent release must invalidate the handle even when the peer is gone. The reader sees an IO error and the forgotten node is reclaimed. The mounted variant requires the same IO error, a joined session and no remaining view reference.

With Rust 1.101.0 targeting `aarch64-unknown-linux-musl`, the release test executable ran as UID 65534 in a read-only, disconnected Linux arm64 container without capabilities. Four tests passed, zero failed, one kernel mount test ignored. The interrupted read passed 25 further repetitions. Target-specific Clippy passed for all Guest helper targets. The compiled test executable had SHA-256 `b551a1654745b7f739f46bef5091dad03692a269a39857386e7c73534af40f44`. Neither this fixture nor the disconnected root filesystem check establishes an actual FUSE mount.

## #1847 integrated checks on `0edfd6da4`

Commit `0edfd6da46a6136cd67ce070f4d25b99f856177c` has tree `d506700a21f0a5331d86947bc5b8281e5933550e`. Its mainline base is `241446052`. A local merge-tree check against `6551967a6` succeeded. That merge tree has no test result.

### Executable identity

The first complete macOS run at `6a6486dd7` reported six successful journeys with counts 3, 6, 3, 9, 4 and 2. During that run the top-level Cargo output changed from SHA-256 `06a9b2c9…` to `ec3d614f…` after J1. A unit fixture reproduced how later steps could receive different bytes. The new runner snapshots each build output in the run's temporary directory, records its SHA-256 and removes the copies on exit. This binds the programs passed via prebuilt arguments. Cargo-managed tests still build their own executables.

The warm cache also reused an incompatible protocol library in an earlier attempt. For the repeat we selected a separate profile with `CARGO_PROFILE_DEV_DEBUG=limited CARGO_PROFILE_TEST_DEBUG=limited CARGO_INCREMENTAL=0` and checked the snapshot hashes. The macOS debug CLI links with a warning about the size of the unwind table. Release performance was not measured.

| Check | Result |
| --- | --- |
| Static and formal | Seven fast suites, 106 OpenSpec items, 35 strict changes and five Quint models passed. Formal runs are bounded. |
| Harness and dependencies | 46 Node cases passed without a skip. Four cargo-deny invocations passed with the existing warnings above. |
| Linux cross-check | Zig 0.17.1 and cargo-zigbuild 0.23.0. `cargo-zigbuild clippy --locked --target aarch64-unknown-linux-gnu --workspace --all-targets --all-features --keep-going -- -D warnings` passed with the Rust cache wrapper unset. The Linux build exposed a macOS-only import and a disallowed expect in a Linux fixture. Both were corrected. |
| Memory and clients | Eight CLI/RPC cases passed over 52 documents. Eleven headless GUI Memory tests and the separate VM evidence selection test passed using the captured executables. Zero ignored. |
| Guest inputs | The existing pinned amd64 archive above ran as the only root again. One offline test ran and passed. The archive was reused. |
| Eval | The CLI digest matched `87196e635baed17c861bf269a2626e248764c8cc2f808532abd5085f4eb25ff0`. The dry run listed 12 tasks. With the real CI status set to false, the bound receipt failed closed for `ci_not_green` and `zero_tasks_executed`. Zero cost. No paid comparison or pass rate. |

### Platform limits

- macOS App checks cover the recorded subprocesses, offline CLI and client fixtures. The simulated workstation is separate from Apple Container.
- Linux App qualification first checks native builds on the namespace-enabled runner, independently of KVM detection. The one parent test requires two child cases. Each compares its selected backend with a fresh CLI doctor. The unsupported PATH case also checks the exact fallback command and a refusal before effects. One batch of kernel probes applies only to the supported child process. Host Git prepares the fixture. A real runner with unavailable kernel support remains outstanding.
- The mounted FUSE check requires a usable device. The OCI and KVM jobs exercise one promotion test each, with a nested Rust test, an unprovisioned workload and a bad digest. A minimal Guest can boot without the optional Rust package. The build must then fail in the Guest. The checks share a runner and prepared Guest inputs. Do not count workflow installation or startup as a successful workload.
- Release packaging uses the helper, BusyBox and pinned digest. Installing a private Rust archive is a separate step. No evidence of a delivered AlanOS boot or runtime is implied.

### Five offline cases outside default Nextest selection

The root workspace listed 5,960 cases with 27 ignored by default on macOS. The following five distinct ignored cases were selected by exact name from the corresponding test executables. Each invocation required one passed, zero failed and zero ignored. We checked that the executable digests stayed unchanged. These eight runs are separate from the default run.

| Fixture | Runs | Observation |
| --- | ---: | --- |
| Offline memory routing | 1 | 24 cases. Recall@32 reached 18/18. BM25 Recall@4 reached 11/18, Precision@4 11/35 and F1 41.5%. Correct abstentions remained 2/6. |
| Seatbelt selected helpers | 1 | pnpm 12.29.0 used the fixture's v11 store. sccache returned 0.23.0. No network install or cache hit claimed. |
| Production search | 2 | All eight filtered late-hit samples had 413 operations, three stat calls and 1,815 reply bytes. See the earlier paired measurements for A. |
| Binary read | 2 | 10 reads and 26 frames, 1,873,777 bytes and a maximum frame of 234,043 bytes. The two local samples took 195 and 226 ms. With 5 ms delay they took 440 and 406 ms. |
| Linked workspace | 2 | Both rounds ran fallback, native, native, fallback in each file-count group. See medians below. |

| Files | Fallback clone / usable (ms) | APFS clone / usable (ms) |
| ---: | ---: | ---: |
| 1 | 316.59 / 343.97 | 516.97 / 550.70 |
| 2,048 | 5656.40 / 5691.50 | 712.47 / 743.81 |

All 16 samples reported 1,060,864 bytes of process disk writes. The file-copy counter excluded shared extents in the native arm. These are elapsed times on a busy machine with concurrent builds. The many-file improvement is reproducible on this fixture. Single-file latency increased. Physical writes and loaded-run tail latency remain unqualified.

### Reconciliation of the two test runs

At `0edfd6da4` the revised macOS Golden E2E receipt passed 11 of 11 checks with no scoped skips. Per-journey counts were 3, 6, 3, 9, 4 and 2. The runner counts a successful Node harness once. The total of 27 is separate from the Nextest count of the same number of ignored tests.

The broader verify-fast run stopped at a stale source assertion, with 4,966 passed, one failed, 966 unexecuted and 27 skipped. The assertion required the previous Root-specific walk error text. It missed the shared clone helper introduced for #1834. Test correction `17ee94d10` now checks that launch calls the shared opener, the opener guards the fid, walks the clone and opens for read/write, and the launch passes ownership to the explicit commit. No production source changed in that revision.

## Qualification at `17ee94d10`

The independent `just quality` gate passed at this revision. Both clean snapshots identified tree `039cc387522004c34731397bf98b125b3b54ddf2`. All 37 static suites, Clippy for the full workspace and minimal CLI, Rust documentation including private items, standalone CLI build, temporary install, upgrade, uninstall and distribution tests passed. The gate generated a debug distribution for the packaging test and did not publish it. PR checks run on separate merge commits.

The [Host results](../align-host-file-access/evidence.md), [file lifetimes](../harden-ap-file-lifetimes/evidence.md), [search measurements](search-evidence.md) and [Memory results](../unify-mounted-memory-recall/evidence.md) retain their respective baselines. Coverage of a platform in one of these checks does not qualify other backends.

Commit `17ee94d10fbc9af7cc68c6be8cfb097f982e9bf2` has tree `039cc387522004c34731397bf98b125b3b54ddf2`. The only change since `0edfd6da4` was in the Root ownership test. Its direct regression and its Cargo-built test both passed. Against upstream `6551967a6` the local merge-tree check succeeded. The tested tree is still based on `241446052`.

- All seven fast suites, 106 OpenSpec items and 35 strict changes, five Quint models, four dependency checks, 46 Node tests and Linux arm64 workspace Clippy passed again.
- The macOS Golden E2E receipt reported J1 to J6 counts of 3, 6, 3, 9, 4 and 2. All eleven checks passed. No OS-scoped skip. Each count is a test or a successful harness invocation. No model call was necessary.
- The CLI and GUI test files used for the supplemental client fixtures matched the Golden receipt by SHA-256. Twelve headless client cases passed, including eleven Memory tests and the simulated VM selection test. Eight CLI/RPC comparisons passed with 52 documents. The mock only saw one catalog request. No install or visual review of the application took place.
- The CLI digest matched the bound Eval dry run. The task catalog contained 12 entries. The explicit CI flag remained false. The gate returned `ci_not_green` and `zero_tasks_executed`, zero cost and no live comparison.
- The pinned Linux archive ran one test successfully as the entire read-only root. Five ignored offline cases ran separately in eight invocations and passed. The root workspace selection remained 5,933 tests, 27 ignored by default.

| Golden artifact | SHA-256 |
| --- | --- |
| CLI | `87196e635baed17c861bf269a2626e248764c8cc2f808532abd5085f4eb25ff0` |
| GUI | `6b73a6323c55400f6ce7aec06d602097a026144b65724a06af0b684816731477` |
| GUI tests | `1bb44bea5b68fa7542ec200e1d368038363545471e626e75347a18cfeb0c3e93` |

### Offline repeats

Automatic recall stayed at 18/18 for the first 32 candidates, 11/18 for the first four final selections, and 2/6 correct abstentions. No claim of better ranking. The filtered namespace case again used 413 requests, three stats and 1,815 reply bytes in eight samples. The paired reference counts are in the search evidence. For the 512 KiB plus seven byte file, both trials recorded 10 reads, 26 frames and 1,873,777 bytes. With 5 ms delay the wall times were 209.3 and 209.6 ms. At zero added delay they were 122.3 and 124.3 ms.

Two more linked workspace ABBA trials gave the following medians. The timings vary substantially with other builds. These trials agree on which workloads benefit from native APFS cloning.

| Cache files | Fallback clone / usable (ms) | Native clone / usable (ms) |
| ---: | ---: | ---: |
| 1 | 216.64 / 239.43 | 336.51 / 361.32 |
| 2,048 | 4625.77 / 4644.90 | 294.69 / 314.06 |

### Terminal environment

The first complete Nextest run with fail-fast disabled ran all 5,933 selected root tests. 5,926 passed. Seven TUI PTY cases failed in an inherited `TERM=dumb` and `NO_COLOR=1` environment. The captured frames showed ASCII output where the tests expected a styled terminal. The seven cases covered the startup frame, issue draft, editor, two quit paths, transcript and welcome. All seven passed on the same executables with `NO_COLOR` removed, `TERM=xterm-256color` and `COLORTERM=truecolor`. The draft preview may also be sensitive to partial frames. We did not change product rendering or remove the explicit dumb-terminal tests.

The complete rerun passed with the following command from the qualification worktree.

```sh
env -u NO_COLOR TERM=xterm-256color COLORTERM=truecolor \
  CARGO_PROFILE_DEV_DEBUG=limited CARGO_PROFILE_TEST_DEBUG=limited \
  CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3 NEXTEST_TEST_THREADS=4 \
  just verify-fast 241446052
```

| Nextest selection | Executables | Passed | Skipped |
| --- | ---: | ---: | ---: |
| Root workspace | 183 | 5,933 | 27 |
| GUI | 3 | 649 | 13 |
| iOS client | 2 | 133 | 0 |

All three Clippy steps and execution-count checks passed. These counts exclude supplemental invocations, even when a separately verified test is in the default skip set. None of the iOS tests ran on a device. The default workspace included all 14 macOS NFS tests, including the temporary live mount. The complete rerun retained the explicit ASCII and no-color controls. Independent CI, physical device and deployment status must be checked separately.

## Follow-up checks through `3fbc2c38c`

The evidence PR retains the original `17ee94d10` base. Three later commits change the Linux fixture, test workflow and recovery diagnostics only.

- [The first Linux job](https://github.com/thinksmart-systems/alan/actions/runs/53211373447/job/164781210502) submitted a private Git program and inspected Rust tools in one request. The existing policy correctly rejected the sequence. At `97a39f852`, [independent read requests](https://github.com/thinksmart-systems/alan/actions/runs/53214473663/job/164791011360) identified Git, rustc 1.97.0 and Cargo 1.97.0 on the selected backend. The test thread then exhausted its stack. The next fixture separates the asynchronous stages and runs native and Guest qualification in independent jobs with the same verified inputs.
- [Linux J3](https://github.com/thinksmart-systems/alan/actions/runs/53211373565/job/164780937509) reported a change to the B receipt during cleanup. A regression test demonstrated that this assertion could hide a prior error. The harness now preserves all errors and still checks final writes. [The rerun](https://github.com/thinksmart-systems/alan/actions/runs/53214473661/job/164790999979) passed all ten Linux checks. Only the Mac GUI was outside scope. The first failure remains unexplained.
- [AlanOS](https://github.com/thinksmart-systems/alan/actions/runs/53211373286/job/164785726033) installed, booted, switched versions and rolled back under QEMU/KVM on merge `817feb986`. This verifies the booted image lifecycle. It leaves the offline Cargo workload inside that system untested.
- On macOS `97a39f852` and `3fbc2c38c` each passed the full quality gate and all 11 Golden checks. Both CLI copies had digest `a1393a9a5e133f3e33fe25da2be750e47005b9a6807356e619d99f21bcd97f67`. Both Eval rehearsals bound those bytes and ran zero model tasks. Each full Nextest rerun passed 6,715 tests with 40 default skips. All 51 harness tests, five bounded models, strict OpenSpec checks and Linux arm64 cross-Clippy passed.
- The latter head repeated the 52-document CLI/RPC comparison, 12 GUI client checks and eight offline checks. Initially the temporary empty environment could not resolve a pnpm launcher. Pointing to pnpm 12.29.0 itself passed the targeted control and full repeat. Final recall stayed at 11/18 and correct abstention at 2/6. Two subsequent ABBA rounds gave first usable medians of 111.40 and 139.60 ms for a single cached file and 1,254.84 and 177.05 ms for 2,048 files, in fallback and native order respectively. The 512 KiB plus seven byte check took ten reads and 26 frames in both trials.

Current CI status and outstanding platform evidence are tracked in [#1847](https://github.com/thinksmart-systems/alan/issues/1847).

Operated runtime: macOS arm64 with temporary filesystems, local Seatbelt processes, a real temporary NFS mount, scoped CLI, GUI and TUI fixtures, local loopback services, and isolated Linux containers. No paid provider, release, installed runtime replacement or automatic merge.

## Integration on `9f7bd686d`

[Candidate](https://github.com/thinksmart-systems/alan/commit/9f7bd686ddec0e5a12ec519a6392c633922730b1) and [CI merge](https://github.com/thinksmart-systems/alan/commit/eb564317b6d52c9d6497301bc31e6ccf3a895e35) have the same Git tree `ab7f2b4684faf96ab03c095bfa0ac13570bebcef`. [#1852](https://github.com/thinksmart-systems/alan/pull/1852) compares against an integration branch with the earlier implementation already present. Passing those checks cannot substitute for review of the underlying branches.

### Local repeat

A shared target previously included one test unique to main. We discarded that run. We reran the terminal command above with `CARGO_PROFILE_TEST_DEBUG=line-tables-only`. All 5,960 root names, suites and ignore flags matched the earlier isolated selection. Nextest passed 5,933 root tests, 649 GUI tests and 133 iOS client tests with 27, 13 and 0 default skips. This includes the 14 macOS NFS tests and the Seatbelt controls. Quality, 51 harness cases, 12 deployment checks, Linux arm64 cross-Clippy, 5 Quint models, 106 OpenSpec items and 35 strict change validations passed. The two J6 transfer cases now observe the Store before rendering progress. Both size modes passed three alternating repetitions.

All 11 Golden checks executed on macOS. J1–J6 counts were 3/6/3/9/4/2. The CLI SHA-256 was `48abb3fd87d9d299cbcda506dc24a9a36e71eb108df180959aa42f2994e21d15`. [Linux](https://github.com/thinksmart-systems/alan/actions/runs/53227863575/job/164833897155) ran 3/6/3/9/4/1 with only the macOS GUI out of scope. The first J3 failure remains unexplained. Local combination `2fe5e2d94` includes main `feeeca9aa`, this candidate and documentation `88e599e33`. It passed the changed GUI suite (652 runs, 13 skipped), both J6 checks, the fast suite and strict OpenSpec. The full run above belongs to the candidate.

Eight CLI/RPC comparisons over 52 documents, 12 client checks and eight supplemental invocations of five ignored tests passed. Manual lookup and automatic recall are different paths. Automatic candidate recall was 18/18, final recall at four was 11/18 and correct abstention was 2/6. [Search](search-evidence.md) reports the paired rerun. Two APFS ABBA rounds measured median clone and time to first usable build as follows.

| Files | Fallback clone / usable (ms) | Native clone / usable (ms) |
| ---: | ---: | ---: |
| 1 | 102.44 / 120.86 | 139.32 / 165.16 |
| 2,048 | 522.74 / 549.11 | 176.94 / 200.43 |

Hash and pack counters each reported 1,048,827 bytes per sample. Fallback copied about 33 MiB per file tree through file APIs. Native copied zero through those APIs. The process write counter stayed at 1,060,864 bytes in all 16 samples. It excludes child processes and does not measure device writes. A single cached file took longer on Native.

The diff mutation gate for #1852 selected two test modules at `137082b37` and reported `failed_zero_work`. Only the AlanOS workflow changed between that revision and `9f7bd686d`. A separate run caught all 25 mutations in Document and FidBuffer. This covers a small subset of the stack. The Eval dry run matched the CLI digest and ran zero paid tasks. There is no live comparison with `58bdf34b9`.

### Linux and AlanOS at `9f7bd686d`

[Native Linux](https://github.com/thinksmart-systems/alan/actions/runs/53227862911/job/164834162508) executed the official Rust and Git fixtures, isolated the read-only dependency, checked actual Git changes, revocation, cancellation and timeout. The normal scenario used one kernel probe batch and the reified namespace. A restricted PATH selected Landlock. Unavailable kernel features are tested with fixtures only.

[Linux Guest](https://github.com/thinksmart-systems/alan/actions/runs/53227862911/job/164834162602) exercised a real FUSE mount, rootless OCI and KVM. The mounted test checked 1,300 names, ownership and mode, parallel reads, revocation, failure during an in-flight read and teardown. The earlier helper checks exercise forget directly. The OCI and KVM runs verified missing, corrupted and valid Rust inputs and checked that private build output did not change the source. Each ran one offline Rust test. Cargo originally failed to lock a file in OCI. Commit `27e35ff77` added flock for open descriptors. An isolated arm64 check confirmed exclusive acquisition, refusal under contention, unlock and reacquisition.

[AlanOS](https://github.com/thinksmart-systems/alan/actions/runs/53227862886/job/164838288532) built both images and booted the installed Workstation under QEMU/KVM. The earlier probe after rollback had produced zero results and failed the guard. This run showed that UID 65534 initially had access to nested KVM. Only the transient test unit hid KVM. A real rootless OCI run on the rolled-back image saw FUSE, crun and Btrfs. It ran one offline Rust test using the same archive digest as the two Linux backends, `c6b59c31487d4ef451b9238806e226b5dee6abbd3db182ef9815eb95655e9ba4`. This exercises the temporary in-process Host with a matching integration executable. Apple Container, a released CLI and physical workstation remain unqualified.

### Abandoned MountFs views

At `9f7bd686d` two new checks timed out with private fids remaining in a shared backing server. One dropped the view. The other interrupted the caller after the first Discard reached the backend. [The fix](https://github.com/thinksmart-systems/alan/commit/af53794346ddfd918f945792350374938bccbcaf) transfers the detached handles to a cleanup task. Dropping the last state synchronously releases kernel leases and schedules Discard within an active Tokio runtime. Explicit teardown waits for the cleanup task and transfers the leases to it. The two cases now observe zero live fids and zero Clunks. All 36 MountFs contracts passed. The incremental mutation gate for this commit caught six mutations, with two unviable and none missed or timed out. An unavailable backend or stopped runtime cannot acknowledge cleanup.

### Qualification for `af5379434`

[Candidate](https://github.com/thinksmart-systems/alan/commit/af53794346ddfd918f945792350374938bccbcaf) and [CI merge](https://github.com/thinksmart-systems/alan/commit/1e6eaae10444d26e72174d556bbf5c560cca3ea4) share tree `11ffa696567ffb6d0e300c410b0bb9301d8090a5`. All previous root test names, suites and skip flags matched. Only the two new cleanup tests were added. Local Nextest passed 5,935 root, 649 GUI and 133 iOS client tests, with 27, 13 and 0 skipped. Quality, fast checks, strict OpenSpec, five Quint models, Linux arm64 Clippy, 12 deployment and 51 harness checks passed. All 11 Golden checks ran, with the same 27 executions on macOS. The CLI SHA-256 was `c870d61f73b20b23bcc34ba48f7fd396ac51f036fe7cf24b981638a777d931d0`. The CLI/RPC comparison, client suite and eight supplemental executions passed again. Recall counts were unchanged.

The [paired search measurements](search-evidence.md) include this revision. Two more APFS ABBA rounds under high build load gave the following medians. Copy, digest, pack and process write counts remained unchanged.

| Files | Fallback clone / usable (ms) | Native clone / usable (ms) |
| ---: | ---: | ---: |
| 1 | 235.45 / 261.53 | 258.03 / 295.86 |
| 2,048 | 3442.95 / 3476.78 | 411.35 / 444.83 |

[Linux Golden](https://github.com/thinksmart-systems/alan/actions/runs/53231459175/job/164845515428) repeated all ten applicable checks with the macOS-only GUI skipped. [Desktop and scripted-provider checks](https://github.com/thinksmart-systems/alan/actions/runs/53231459175/job/164845515790) passed separately. [Native Linux](https://github.com/thinksmart-systems/alan/actions/runs/53231459021/job/164845682363) again selected the reified namespace and the Landlock fallback in the respective scenarios. The [Guest job](https://github.com/thinksmart-systems/alan/actions/runs/53231459021/job/164845682376) repeated the real FUSE mount, OCI, KVM and five workstation cases. Both isolated workloads ran one Rust test with the same digest recorded above.

The [installed AlanOS Workstation](https://github.com/thinksmart-systems/alan/actions/runs/53231459023/job/164849436688) switched to v2 and rolled back to v1. UID 65534 ran the OCI integration case and the embedded Rust test on kernel 6.19.14-101.fc42.x86_64. Both passed. The Rust archive digest matched both Linux jobs. This check uses the integration executable and the same scope as the previous boot.

The [Linux workspace](https://github.com/thinksmart-systems/alan/actions/runs/53231459175/job/164845515456) passed 5,938 tests. [Hosted macOS](https://github.com/thinksmart-systems/alan/actions/runs/53231459175/job/164845515452) passed 5,946. Each skipped 27 and executed both new cleanup tests. There were 18 successful PR checks and three skips (Alan Comp, APNs Wake Bridge and coverage). After all three workflows passed, Eval dry-run verified the candidate and CLI digest again. The receipt has `ci_green=true`, `passed=false` and only `zero_tasks_executed` remaining. Zero model tasks cost $0. There is no authorized live score or regression delta.

Operated runtime: macOS arm64 with temporary Hosts, local mock services, Seatbelt, APFS and a temporary read-only NFS mount. Hosted Linux and macOS, real FUSE, rootless OCI, KVM and a disposable AlanOS workstation were also exercised. No Apple Container, iOS device, physical desktop qualification, paid turn, release or merge.
