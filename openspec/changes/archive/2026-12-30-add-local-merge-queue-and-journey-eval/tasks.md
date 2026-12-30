# Tasks

## Phase 1: Local Blind Review, Single-Writer Merge Queue & `alan-dev`

- [x] 1.1 Add local flagship heterogeneous blind review CLI/script enforcing `reviewer_family != builder_family`, flagship allowlist, `:ro` diff-only context, live-repro blocker rule, and 1–2 round cap. (PR #1694 `da022623e`; calibrated allowlist, Node 26 `--allow-net`, and `-U8` diff context in PR #1727 `84836e97a`.)
- [x] 1.2 Implement the local Apple Silicon single-writer Merge Queue (`scripts/merge-queue/`): FIFO queue intake from worktree branches, batching (`<= 3`), core-path solo detection (`kernel`, `agent-engine`, `sandbox`, `provider-routing`), warm `CARGO_TARGET_DIR` + `sccache` reuse, exact-SHA Layer B execution, fail-closed `O(log N)` bisect isolation, and linear fast-forward push to `origin/main`. (PR #1711 `e41cc5bbb`.)
- [x] 1.3 Add zero-work guards to the repository quality and test gates so zero executed tests or silently skipped affected crates fail closed. (PR #1695 `d6fc1ae49`, PR #1697 `d010fdeff`; 3-lane `pre-push` and fail-closed startup-bound quality stamp in PR #1725 `8778ff4ea`.)
- [x] 1.4 Add `just install-dev` installing the locally built binary to `~/.local/bin/alan-dev` without overwriting the installed `stable` `~/.local/bin/alan`. (PR #1695 `d6fc1ae49`; POSIX wrapper subcommand invocation fix in PR #1722 `89a8f37f5`.)
- [ ] 1.5 Update GitHub `main` branch protection and `ci.yml` so internal Merge Queue pushes land linearly without blocking on GitHub PR `@codex review` threads, while `push: main` runs asynchronous Linux/cross-OS verification and external PRs remain supported. (`.github/workflows/ci.yml` updated in PR #1697 `d010fdeff` and PR #1710 `82b470729`; only the remote GitHub `main` branch protection toggle awaits repository owner switch.)

## Phase 2: Golden User Journeys (`J1`–`J6`), Harness Consolidation & Shift-Left Gates

- [x] 2.1 Codify canonical `J1`–`J6` Golden User Journey specifications and assertions as the repository project-goals north star. (PR #1677 `9f59fcb88`, PR #1703 `356d38cca`.)
- [x] 2.2 Implement `just e2e` running deterministic `J1`–`J6` journeys end-to-end through real compiled binaries, real Unix PTY, real OS sandbox, real `q` mounts, and mock LLM providers, and wire `just e2e` into Layer B of the Merge Queue. (PR #1703 `356d38cca`, PR #1710 `82b470729`, PR #1711 `e41cc5bbb`.)
- [x] 2.3 Audit `scripts/harness/` against `J1`–`J6`; migrate journey-aligned coverage into `just e2e` or `just eval` and remove redundant or superseded harness scripts. (PR #1710 `82b470729`, 60 redundant harness files retired, `-4,848` net LOC.)
- [x] 2.4 Wire diff-scoped mutation testing (`cargo-mutants --in-diff`) and core-solo interleaved ABBA performance/memory benchmarks into Layer B. (`scripts/diff-mutants.mjs` and `scripts/abba-bench.mjs` in PR #1702 `f22d096fa`; Layer B Merge Queue wiring in PR #1711 `e41cc5bbb`.)

## Phase 3: Debounced Beta & Daily Eval-Gated Stable Promotion

- [x] 3.1 Update `.github/workflows/release-beta.yml` to run on a non-cancelling 1-hour scheduled cadence (when `main` has new eligible commits) plus `workflow_dispatch`, eliminating push-storm build cancellation and Apple notarization churn. (PR #1705 `86c979a9d`, PR #1715 `666607009`; Git Refs API rolling `beta` tag update with optional `RELEASE_PUBLISH_TOKEN` and `release.yml` promotion guard in PR #1744 `9f17743f1`.)
- [x] 3.2 Implement `just eval` running the real-model `J1`–`J6` task suite against an exact-SHA signed `beta` binary, emitting a SHA-bound Eval Receipt JSON compared against the previous `stable` baseline (hard redlines + pass-rate/regression thresholds). (PR #1705 `86c979a9d`; `/mnt/llm` live transport, J2 sibling grant probe, and 24-turn timeouts in PR #1726 `5fc23cd37`; provider-native `finish_reason` normalization in PR #1740 `304ce39b5`.)
- [x] 3.3 Update `promote-stable.yml` and add a daily scheduled promotion workflow that short-circuits on no-op days, verifies cross-OS CI and the exact-SHA Eval Receipt, auto-increments patch SemVer, and publishes the immutable `stable` release. (PR #1705 `86c979a9d`; Git Data API `create_stable_tag()` and `release.yml` promotion guard in PR #1744 `9f17743f1`.)
- [x] 3.4 Establish the feedback loop turning any Layer C Eval failure or daily dogfooding bug into a new deterministic Layer B regression case. (`--regression-out` export in PR #1705 `86c979a9d`; live Eval and dogfooding findings closed with deterministic Layer A/B regression tests in PR #1722 `89a8f37f5`, PR #1727 `84836e97a`, PR #1737 `217aa0b29`, and PR #1740 `304ce39b5`.)

## Phase 4: Verification, Self-Hosting & Archive Readiness

- [x] 4.1 Calibrate the flagship reviewer allowlist using a 5–10 historical-diff blinded evaluation set and migrate blind review dispatch to Alan-native `/mnt/llm` role routing + `:ro` `/proc` isolation. (56-run blinded historical-diff calibration across 7 configs; calibrated allowlist in PR #1727 `84836e97a`; direct tool-free Alan `/mnt/llm` `llmfs` runner in PR #1746 `b412a4d10`.)
- [x] 4.2 Run full verification (`just openspec-check`, `just quality`, `just e2e`, Merge Queue dry-run with simulated faulty commit bisect, and `promote-stable.yml --dry-run`), recording checked commands, unchecked items, residual risk, and `Operated runtime:`. (Recorded in `verification.md`.)
- [x] 4.3 After implementation lands on `main`, sync delta specs into `openspec/specs/repository-quality-gate/spec.md` and `openspec/specs/runtime-harness-contract/spec.md` and archive this change under `openspec/changes/archive/2026-12-30-add-local-merge-queue-and-journey-eval/`.
- [ ] 4.4 Replicate the validated Merge Queue, blind review policy, and Golden Journey E2E/Eval template to Cadio and `thinksmart-systems/skills` (`tm`). (`thinksmart-systems/skills#12` `47d7c8b4f` merged and installed org-wide; Cadio PRs tracked in `thinksmart-systems/cadio`.)
