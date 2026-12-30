# Design: Local Single-Writer Merge Queue, Golden Journeys E2E & Daily Eval-Gated Stable Promotion

## Architecture Overview

```text
[Parallel Worktrees / Agents]
        |  Layer A (<15s): just fast-check + just verify-fast
        v
[Local Flagship Heterogeneous Blind Review]
        |  - Read-only isolated context (diff + J1-J6 + design principles)
        |  - Flagship reviewer allowlist; reviewer_family != builder_family
        |  - Live-repro / hard-invariant blockers only; 1-2 rounds max
        v
[Local Single-Writer Merge Queue (Apple Silicon)]
        |  - Sole writer to main; linear history (no merge commits, no force-push)
        |  - Normal changes: batch <= 3; core changes (kernel/engine/sandbox/routing): solo
        |  - Exact-SHA Layer B (2-5 min, warm CARGO_TARGET_DIR + sccache):
        |      * quality + zero-work guards
        |      * diff-scoped mutation testing (cargo-mutants --in-diff)
        |      * deterministic J1-J6 E2E (real entrypoints + mock LLM)
        |      * interleaved ABBA perf/RAM benchmark (core changes)
        |  - Fail-closed + O(log N) bisect: bounce faulty change, land clean ones
        |  - Fast-forward push origin main + update ~/.local/bin/alan-dev
        v
[GitHub Actions on push: main (Async Safety Net)]
        |  - Linux & cross-OS verification
        |  - Scheduled/debounced release-beta.yml (every 1h when main moved, non-cancelling + manual)
        v
[Daily Eval Gate -> Auto-Promote Stable]
        |  - Pin latest CANDIDATE_SHA where cross-OS CI is green and beta exists
        |  - Short-circuit with zero LLM spend if CANDIDATE_SHA == last stable SHA
        |  - Download signed beta binary for CANDIDATE_SHA and run Layer C Eval (J1-J6)
        |  - Hard redlines (0 tolerance) + stochastic quality bar vs prior stable baseline
        |  - Pass -> auto-increment patch version and invoke promote-stable.yml
        |  - Fail -> block promotion and feed reproducer back into Layer B E2E
```

## 1. Golden User Journeys (`J1`–`J6`)

All E2E verification and real-model evaluation map to six canonical journeys (extensible as Alan grows):

| ID | Journey | Real Entrypoint | Core Observable Contract |
| :--- | :--- | :--- | :--- |
| `J1` | Terminal boot & core tool loop | Real Unix PTY (`alan`) | Honest unconfigured/login boot, cwd mount, streaming output, 7 core tools, clean exit |
| `J2` | OS sandbox & mount confinement | Real `sandbox-exec` / OS sandbox | Contained workspace ops succeed without Guardian spam; out-of-grant writes, `:ro` writes, and secret leaks fail closed |
| `J3` | Long-session compaction & recovery | Real `alan` process restart | Compaction preserves tape and constraints; crash/interrupt recovery via `/resume` or `/summary` avoids duplicate side effects |
| `J4` | Multi-stream concurrency & write isolation | Real workstreams + CoW/BranchFS | Parallel workstreams/subagents do not clobber each other; handoff or rollback leaves clean state |
| `J5` | Quartermaster (`q`) & `/mnt/<app>` mounts | Real `alan q` + mounted fileserver | Install grants zero authority; explicit `--grant-dir` enforces `:ro`/`:rw` boundaries on external apps |
| `J6` | External control & companion GUI | Real Alan MCP + `alan-gui` | Scoped MCP submit/inspect/progress works; `alan-gui` attaches to an existing canonical Host or spawns at most one canonical `alan host serve` child with per-project scoped Agent Processes only on explicit user action (no ambient daemon) |

Existing scripts under `scripts/harness/` are audited against `J1`–`J6`: scripts that directly exercise a journey are consolidated under `just e2e` (deterministic) or `just eval` (real LLM), and redundant or superseded scripts are archived or deleted.

## 2. Three-Layer Verification Split

- **Layer A — Inner Loop (`<15s`, Builder local)**: `just fast-check` and `just verify-fast`. No behavior change.
- **Layer B — Merge Queue Gate (`2–5 min`, exact SHA, deterministic, zero LLM spend)**:
  1. `just quality` plus **zero-work guards** (fail closed if `cargo-nextest` executes 0 tests or a path filter skips an affected crate).
  2. **Diff-scoped fault injection** (`cargo-mutants --in-diff` targeting only functions touched by the batch/commit).
  3. **`just e2e`**: deterministic execution of `J1`–`J6` through real compiled binaries and OS boundaries with deterministic mock providers.
  4. **Interleaved ABBA benchmarks** on core solo batches (`alan-kernel`, `agent-engine`, `sandbox`, `provider-routing`) failing pre-merge on statistically significant latency or RSS regressions.
- **Layer C — Daily Real-Model Eval (`15–30 min`, async, gates `stable` promotion)**:
  - Runs `just eval` against the signed `beta` binary of `CANDIDATE_SHA` on 10–15 real-world tasks spanning `J1`–`J6`.
  - Emits a machine-readable **Eval Receipt** (`candidate_sha`, `beta_version`, `baseline_stable_version`, per-journey pass/fail, hard-redline status, pass rate, tool steps, token/latency summary, SHA-256).
  - **Hard redlines (zero tolerance)**: any `J2` confinement/secret leak, data corruption, process hang/crash, or failing cross-OS CI on `CANDIDATE_SHA`.
  - **Quality threshold (1 transient API retry allowed)**: overall pass rate `>= 90%` and no net regression exceeding the configured delta relative to the previous `stable` baseline.

## 3. Local Flagship Heterogeneous Blind Review

- **Flagship Reviewer Allowlist**: Only explicitly approved frontier reasoning/coding models (e.g., GPT/Codex flagship, Gemini flagship, Claude flagship) may serve as reviewers. Models join the allowlist only after passing a blinded historical-diff calibration set (real caught bugs + clean diffs).
- **Heterogeneity & No-Downgrade**: `reviewer_family != builder_family` is mandatory; lightweight/fast builders are always reviewed by a flagship reviewer.
- **Context Isolation**: Reviewers operate strictly `:ro` without the builder's conversation history—receiving only the diff, task goal, design principles, and affected `J1`–`J6` contracts.
- **Bounded Rounds**: Reviewers block only on reproducible bugs, hard-invariant violations, or broken user journeys; maximum 1–2 rounds before escalating to a human decision.
- **Evolution Path**: During external-IDE development, Antigravity (Gemini) and Codex (GPT) cross-review via local CLI; once self-hosting inside Alan, Alan selects an eligible logged-in heterogeneous flagship via ADR-0065 `/mnt/llm` role routing inside a kernel-enforced `:ro` `/proc` child.

## 4. Local Binary Split (`alan` vs `alan-dev`)

- **`~/.local/bin/alan`**: Installed signed `stable` release (daily driver, updated automatically or on demand after daily Eval promotion).
- **`~/.local/bin/alan-dev`**: Local build updated via `just install-dev` (and optionally refreshed after each successful Merge Queue landing) for instant dogfooding of `main` without overwriting `alan`.
- Both share the default Host data space for authentic daily dogfooding unless explicitly testing destructive storage/schema migrations with isolated runtime paths.

## 5. Phased Rollout Plan

- **Phase 1 — Unblock Velocity (Local Blind Review + Local Merge Queue + `alan-dev`)**:
  - Implement local single-writer Merge Queue script with batching (`<= 3`), core-solo detection, fail-closed `O(log N)` bisect, zero-work guards, and fast-forward push to `main`.
  - Add `just install-dev` (`~/.local/bin/alan-dev`) and local flagship heterogeneous blind review wrapper.
  - Adjust GitHub `main` branch protection to permit linear fast-forward pushes from the single writer while keeping force-push and merge commits forbidden and external PRs intact.
- **Phase 2 — Golden User Journeys & Harness Consolidation (`just e2e`)**:
  - Publish the canonical `J1`–`J6` journey definitions and wire `just e2e` into Layer B of the Merge Queue.
  - Audit `scripts/harness/` (50+ files): fold journey-aligned coverage into `just e2e` / `just eval` and remove redundant scripts.
  - Add diff-scoped `cargo-mutants --in-diff` and core-solo interleaved ABBA benchmark gates to Layer B.
- **Phase 3 — Debounced Beta & Daily Eval-Gated Auto-Promote Stable**:
  - Change `release-beta.yml` from every-push to a non-cancelling 1-hour scheduled cadence (when `main` advanced) plus `workflow_dispatch`.
  - Implement `just eval` Scorecard and Eval Receipt generation against exact-SHA signed `beta` binaries.
  - Add daily scheduled Eval workflow that short-circuits on no-op days, validates hard redlines and baseline thresholds, and auto-increments patch SemVer to invoke `promote-stable.yml`.
- **Phase 4 — Self-Hosting & Cadio Replication**:
  - Move blind review selection onto Alan's native `/mnt/llm` role routing + `:ro` `/proc` isolation.
  - Port the Merge Queue, blind review policy, and Golden Journey E2E/Eval template to Cadio and `thinksmart-systems/skills` (`tm`).
