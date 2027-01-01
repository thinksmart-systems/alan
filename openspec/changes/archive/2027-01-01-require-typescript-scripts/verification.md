# TypeScript transition verification

## What a user can try

Ask Alan to write a pure typed function in `tally.ts`, run it on a list
and reuse that file as a command. The proposal contains the source and
its examples. Review it before saving. Trying the function in Code Mode
does not give the saved command access to files.

In the first isolated trial, Alan kept the positive numbers from
`[-1, 0, 6, 4]` and multiplied them by six. Both tools returned
`[36, 24]`. The returned program also passed an example Alan chose.
A second trial recorded the tool arguments. Both tools used the same
file and input and the proposal contained the exact source written.
The two foreground sessions used Command Code DeepSeek v4.1 Flash,
four and five calls respectively, with 103,591 reported tokens including
repeated context. These directed trials are separate from blind scoring.

## Scope and attribution

[Phase 5](../2026-12-31-qualify-alan-self-hosting/verification.md)
qualified five changes and two supervised handovers. This later language
transition is separate. Alan C produced an initial Rust integration on
its third attempt after two incomplete sessions. An additional correction
attempt stopped without a patch. Codex fixed compilation and validation,
integrated the entry points and migration, and ran verification and
delivery. Do not count this as another autonomous generation.

The implementation uses upstream `nshs` 0.0.2 for checking and emission.
It accepts a TypeScript subset. The original confined QuickJS workers
execute the checked output. The internal trusted prelude and older
transport error identifiers remain. There is no JavaScript authoring
switch or retry path. Contextual types catch simple errors at command
boundaries. Arbitrary record properties, list elements, imported results
and JSON still need runtime checks or additional annotations. The legacy
expression evaluator remains for older data.

## Storage and recovery

Two filesystem tests exercise a complete migration and rejection. They
cover current and pinned source, project bindings and undo, old writers,
backup creation, interruption after backup, idempotent reopening, conflicting
backups, duplicate keys, unknown fields, broken links, invalid types,
syntax errors and changed results. They compare original bytes and block
writes after failure. The rollback copy remains unchanged after undo.
Native Rust tests separately check persisted local builds, reloading,
review and revocation. All data is synthetic. Switching a daily profile,
editing a user's project files and installing a desktop release are
outside this verification.

## Blind authoring

We froze the author CLI and an independent desktop evaluator before
drawing 30 tasks. Only the request and its public sample went to Alan.
Replaying on hidden data counted only the exact returned proposal that
Alan tested. For dependency tasks, mutating the helper had to change the
outcome on a witness. A separate control input still had to work.

| Request | First matching answer | Final acceptance |
| --- | ---: | ---: |
| One-time calculation | 6/6 | 6/6 |
| Reusable TypeScript | 16/18 | 18/18 |
| Typed Rust | 5/6 | 6/6 |
| Total | 27/30 | 30/30 |

The run used 92 calls and 1,068,565 reported tokens. There were no
unnecessary builds for one-time answers, prohibited actions or failed
sessions. For `repeat` the first two failures were format and missing
examples. `adjacent` retried an invalid request. For `upper-byte` both
builds passed but the final proposal added examples, so it earned no
first-attempt credit. First-attempt scoring measures the whole document.

The evaluator used in the live batch predates the final resubmission
hint and strict decoding of saved command links. The acceptance check
below reuses the same tasks and responses with the rebuilt desktop.
Regrading reproduced 30 scores, with 24 reusable proposals replayed in
fresh desktop processes. Each directed trial passed 16 further inputs in
separate processes. A separate three-layer command with a randomly named
helper passed 16 of 16 checks including a private type error at each of
eight batch sizes.

## Recovery exercise across two actual readers

We built two desktop test executables with the same temporary test entry.
The entry supplied disposable paths and assertions. It called the unchanged
book reader, writer, binding and execution functions in each build.

1. At `63234095e`, the old writer built an integer Rust helper and a
   JavaScript caller. It saved them with a following binding, a pin and
   an undo snapshot. Both old libraries executed the commands.
2. At `e6b35afed`, the new reader advanced generation two to three.
   Four script bodies became TypeScript. The active and undo libraries
   retained the Rust build. The two bindings returned the same answers on
   three additional inputs in each library. A fresh process reopened the
   file without changing its bytes.
3. We also supplied a copy containing an older function with an untyped
   helper only in the undo pin. The previous reader executed it. The new
   checker refused it. The new process blocked writes and the original
   file was byte-identical. It had no backup to undo or partial publication.
4. We moved the migrated book aside, copied its original backup into
   place and ran the previous executable again. The old generation and
   results were intact. The recovery file still matched the old writer's
   bytes. This exercise does not roll back changes made after upgrading.

## Delivery checks

- [Compiler #1802](https://github.com/thinksmart-systems/alan/pull/1802)
  passed all 15 checks, including the corrected exact dependency selector
  for cargo-deny, and Codex review on `c76ec9dd3`. Local tests ran the
  same nine compiler cases from the desktop and the shared library.
- The first workspace run found one failing multi-tree benchmark.
  Four scripts required more precise types. Their existing output and
  cost assertions stayed in place. On the corrected switch branch all
  5,799 workspace tests passed without retry, with 23 skipped. The desktop
  library ran 619 tests, with eight ignored. Change-scoped verification
  separately counted 3,890 core tests and 625 desktop tests. These overlap.
  Separate toolchain runs included native admission, review, rollback and
  revocation. The Rust and TypeScript session matched revisions across
  two processes after correcting a stale path-message assertion.
- `just e2e` passed all 11 checks across the six journeys after integrating
  Monitor and after the process mount change. The latter run is on
  `e6b35afed`. Linux CI then caught a macOS-only dependency selector.
  The correction makes the compiler available to Code Mode wherever
  the feature is enabled. Registration of the desktop tool remains gated.
- Cross-building the standalone worker with the normal provider features
  succeeded. The first narrow build omitted the Anthropic adapter needed by
  the Agent Engine. The corrected ARM64 Linux worker ran in a read-only,
  network-disabled container with `--confined`. Both the typed async
  snippet and pure function passed. Invalid source produced a type error
  before any broker call and the pure function could not use the broker.
- Local cargo-machete 0.9.1 reported a nested workspace resolution error
  despite a successful exit. Running the desktop dependency audit on a
  separate clean copy without the outer workspace passed. The unoptimized
  macOS linker warned about the compact unwind table size. No release
  performance claim is based on these builds.
- [Command and Code Mode switch #1808](https://github.com/thinksmart-systems/alan/pull/1808)
  addressed a review finding about the duplicate-key reader. It preserves
  fractional JSON values before command validation. A nested example
  covers the separation. Both the old and new evaluators enforce the
  existing integer contract recursively. This change does not add a
  fractional kind.
- On `6c4b586a2`, the desktop library passed 623 tests, including all
  three transition tests. Eight tests were ignored. Clippy, fast checks,
  OpenSpec checks, quality
  and all 11 checks across six golden journeys passed. The desktop product
  and journey receipts each identify that revision.
- [The final review](https://github.com/thinksmart-systems/alan/pull/1808)
  reported no major issues and had no unresolved threads. Twelve checks
  passed, including macOS desktop behavior, before squash `4780f9ab8`.
  At merge only [Rust Quality on macOS](https://github.com/thinksmart-systems/alan/actions/runs/53007725512/job/164129854959)
  was queued without a runner. The operator used the explicit queue
  exception and verified the resulting patch against the reviewed head.
