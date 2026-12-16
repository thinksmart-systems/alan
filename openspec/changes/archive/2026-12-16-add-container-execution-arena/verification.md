# Phase 7 verification

The implementation reached main at `6b1ee140`. PRs #1360–#1368 and #1371 each passed CI and Codex review on the merged PR head with no unresolved threads. The [canonical contract](../../../specs/container-execution-arena/spec.md) describes the supported behavior. See the [design](design.md) for runtime prerequisites and the manual promotion procedure.

## Observed behavior

| Workflow | Evidence |
| --- | --- |
| Offline development | #1360 and #1362 ran the Alan aP version module's Rust tests on an Apple Silicon microVM. Omitted sources and Host environment markers were absent. TCP and UDP probes failed. Cancellation reclaimed the guest and a nonzero exit preserved its code. Missing prerequisites refused execution. |
| Service access | #1361 exercised read-only, writable and missing files in a FUSE contract fixture. #1362 tested delegated read-only Metrics and GitHub views, the child PID, omitted services and revocation through an open descriptor. Production guest service grants remain read-only. |
| Workstream authority and observation | #1363 tested inherited minimums and restricted recovery. #1364 verified the last completed shell observation through ProcFS, TUI status and Inspector Context. Two PTY tests and 152 GUI tests passed. Refusal and cancellation do not create new execution evidence. |
| Review and promotion | #1365 exercised the built CLI against a live Host. The source remained unchanged until a reviewed text edit was staged on the Workstream clone and the exact handoff was approved. Stale evidence, conflicts and revoked authority failed closed. |
| Dependencies | #1366 verified concurrent disposable caches and read-only snapshots. A separate operator-provisioned Apple VM probe ran Cargo offline, pnpm 10.24.0 and pip 25.3 against local archives. No Host package manager configuration was mounted. |
| Linux execution | #1367 and #1368 qualified KVM and scoped aP. [#1371 Linux Guest](https://github.com/thinksmart-systems/alan/actions/runs/49698071876) ran the same Workstream on Btrfs under rootless OCI and KVM. With KVM inaccessible the inherited VM minimum was refused. OCI shared kernel 7.0.0-1018-aws with distinct user, mount, PID and network namespaces. The microVM ran 6.12.115. Both exercised exit 33, fresh caches, service reads, cancellation, revocation and reviewed promotion. |

## Reproduction and limits

- Operated runtime: macOS 27.2.1 arm64, Rust 1.97.0, Apple container 1.7.1, static Linux arm64 helper. Linux Guest CI used Ubuntu 24.04 x86_64. A separate Alpine arm64 crun probe observed three running guest processes before cancellation and none afterwards.
- On a prepared Apple Host run the ignored `guest_mount`, `apple_guest_runs_alan_ap_tests_offline_in_a_private_clone` and `apple_guest_text_requires_reviewed_host_promotion` tests in `alan-os-host`. The [Linux Guest workflow](../../../../.github/workflows/linux-guest.yml) supplies the Linux prerequisites and test commands.
- Apple and OCI use the same private guest listener connection loop. KVM and OCI share Linux staging, capability drop and teardown. All three reuse the Host scope checks, aP request loop and result capture. No parallel backend registry was introduced.
- The pinned Apple image supports Cargo. Linux starts with BusyBox. Node and Python require operator-supplied packages. Guest execution requires explicit Rust project inputs, native CoW and platform prerequisites. No automatic runtime installation or packaged availability is implied.
- Service content used fixtures. Live OAuth, real provider traffic, manual GUI visual acceptance and other OS or runtime versions were outside this qualification.
