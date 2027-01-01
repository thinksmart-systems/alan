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
| Coverage by issue | See [file lifetimes](../harden-ap-file-lifetimes/evidence.md), [Host](../align-host-file-access/evidence.md), [search](../evolve-alan-development/search-evidence.md), [Memory](../unify-mounted-memory-recall/evidence.md) and the execution sections above. |

The successful-read vocabulary remains compatible with the legacy fixture. Writers require the revised operation on both ends. A lost commit response cannot be retried automatically. Independent writers outside the filesystem protocol can still race the final replacement. Large memory queries and mount listings may hit their explicit limits.

Operated runtime: macOS arm64 and APFS, local direct and framed Rust fixtures, temporary Hosts and Stores, a local NFS mount, Seatbelt, Node.js, Quint, and isolated Linux containers. No real model turn or change to the installed application. The installed Alan Host was used for scoped development progress records only.


## #1843 interrupted reads at `7f5fb4e7c`

This test-only follow-up to `6a6486dd7` waits until the fixture receives a read before closing the attachment. A subsequent release must invalidate the handle even when the peer is gone. The reader sees an IO error and the forgotten node is reclaimed. The mounted variant requires the same IO error, a joined session and no remaining view reference.

With Rust 1.101.0 targeting `aarch64-unknown-linux-musl`, the release test executable ran as UID 65534 in a read-only, disconnected Linux arm64 container without capabilities. Four tests passed, zero failed, one kernel mount test ignored. The interrupted read passed 25 further repetitions. Target-specific Clippy passed for all Guest helper targets. The compiled test executable had SHA-256 `b551a1654745b7f739f46bef5091dad03692a269a39857386e7c73534af40f44`. Neither this fixture nor the disconnected root filesystem check establishes an actual FUSE mount.
