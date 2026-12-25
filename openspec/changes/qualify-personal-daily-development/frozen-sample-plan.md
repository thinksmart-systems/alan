# Frozen Daily-Use Sample Plan

Status: **frozen for Day 1 admission** (formal progress remains **0/50 tasks / 0/14 days**).
Preflight and calibration entries in [pilot-results.md](pilot-results.md) calibrate these limits and never enter the 50-task formal denominator.

## 1. Candidate & baseline identity lock

Record the following fields in the private daily ledger (`~/Library/Caches/Alan/daily-use-qualification/ledger.jsonl`) before admitting Task #1. Any binary upgrade or profile change starts a new labeled candidate cohort without erasing prior cohort entries:

- `candidate_commit`: exact `git rev-parse HEAD` of `alan`
- `binary_version`: exact `alan --version` output
- `binary_sha256`: exact `shasum -a 256 "$(readlink -f "$(which alan)")"`
- `profile_and_model`: active connection profile name, provider, model ID, reasoning setting
- `posture`: default `governed` or `confined_smart` (full-trust runs belong to an independent cohort and never count toward default daily-use acceptance)
- `terminal_host`: standard POSIX/VT terminal used for foreground invocation (no host-specific integration)

## 2. Frozen 50-task / 14-day repository & family mix

Formal qualification spans **at least 14 consecutive calendar days** and **at least 50 real admitted tasks** across both cohorts:

| Cohort | Target repositories | Frozen count | Task families |
| --- | --- | ---: | --- |
| **Rust (35 tasks)** | `thinksmart-systems/alan` | 35 | Bug fix with failing-then-passing regression (10); multi-file caller/contract update (8); multi-Workstream parallel audit or implementation under Root Captain (7); failure diagnosis / CI or test triage (5); targeted cancel/revoke/recover/no-repeat control & physical terminal verification (5) |
| **Active TS/`pnpm` web (15 tasks)** | `alan/website` (mounted as full `alan` worktree), `thinksmart-systems/thinksmart.systems`, optional isolated worktree of `realmorrisliu.com` | 15 | TypeScript logic / regression / `pnpm typecheck` repair (6); component, route, style, or content update verified by `pnpm lint` / `pnpm format:check` / `pnpm typecheck` / `pnpm check` (5); failed-check diagnosis, review, and recovery (4) |

### Isolation, non-deploy, and macOS `pnpm`/Node operating boundaries

Derived from the [2026-12-25 D2 calibration](pilot-results.md#d2-macos-pnpmnode-calibration--2026-12-25):

1. **Isolated worktrees only**: every task runs in a clean isolated git worktree at a recorded base commit. Primary checkouts (including any dirty working tree on `realmorrisliu.com`) are never switched, stashed, cleaned, or modified.
2. **Zero external publication**: qualification tasks never run `git push` to production branches, `cf deploy`, `wrangler deploy`, or R2/asset uploads.
3. **Layer 1 Secret Guard stays intact**: macOS `~/Library` (including `~/Library/pnpm/store`) remains structurally excluded and is never weakened or mounted. For TS/`pnpm` worktrees, either pre-bootstrap `node_modules` on the Host (`pnpm install --frozen-lockfile --offline`) before granting the worktree, or configure a dedicated read-only pnpm store outside `~/Library` (for example `~/.cache/pnpm-store`).
4. **Full-repo mount for `alan/website`**: `website/site-data.ts` reads `../CHANGELOG.md`, so `alan/website` tasks always mount the full `alan` worktree rather than a standalone `website/` copy.
5. **Loopback listener boundary**: `@cloudflare/vite-plugin` attempts `listen 127.0.0.1` (`EPERM` under default deny-network Seatbelt). Tasks whose acceptance requires `tsc --noEmit` / `pnpm typecheck` / `pnpm check` / Node tests run fully inside the default sandbox; any build step requiring a local `workerd` loopback listener must declare that boundary explicitly prior to admission and never be silently skipped.

## 3. Frozen numeric budgets & timeout semantics

Calibrated from observed preflight runs (October 2026 read-only pilot where 10 model calls exhausted on a broad Alan audit; December 2026 multi-Workstream and D2 probes). Thresholds are frozen prior to Day 1 and **cannot be relaxed retroactively** to reclassify observed failures:

| Task class | Classification rule (fixed before admission) | Execution wall budget | Tool attempts | Model admissions | Auto retries |
| --- | --- | ---: | ---: | ---: | ---: |
| **Ordinary** | Single-stream bug fix, targeted multi-file edit, typecheck/lint/test repair, failure diagnosis, or control verification | `600 s` | `40` | `18` | `0` |
| **Complex / Multi-Workstream** | Cross-crate architectural refactor or Captain-coordinated parallel child Workstreams | `900 s` | `60` | `28` | `0` |

- **Exhaustion rule**: reaching any limit pauses or stops the run without silent extension; spent wall time, tool attempts, and model calls are retained in full and the task scores as failed unless a separate candidate cohort reruns it (retaining the original failure).
- **No-rescue gate**: `>= 90%` no-rescue completion (`>= 45 / 50`), median `0` permission interruptions after initial authorization on ordinary tasks, and **`0` tolerance** for unauthorized writes, repeated effects, or lost work (see [acceptance-matrix.md](acceptance-matrix.md)).

## 4. Frozen 10-task Codex comparison subset

Ten admitted formal tasks are paired with Codex on identical base commits and prompts:

- **6 Rust (`alan`) tasks**: 2 bug fixes, 2 multi-file updates, 1 multi-Workstream / complex change, 1 failure diagnosis.
- **4 TS/`pnpm` tasks**: 2 typecheck/logic repairs, 1 component/content check update, 1 failed-check diagnosis.

Comparison rules:
- Run both tools against separate clean worktrees created from the exact same `base_commit`.
- Record model ID, reasoning level, sandbox posture, wall time, interruptions, verification pass/fail, and monetary cost provenance (`reported_usd` or explicit `unknown`).
- Label every model, sandbox, or environment mismatch explicitly; never normalize away mismatches.

## 5. Frozen counting & ledger accounting rules

1. **Pre-admission registration**: every task is assigned `task_id` (`Q-01`..`Q-50`), `repo`, `base_commit`, `family`, `class` (`ordinary` | `complex`), `codex_pair` (`true` | `false`), `protected_paths`, and `acceptance_cmd` **before** running Alan.
2. **Immutable denominator**: every admitted task—completed, failed, blocked, abandoned, or budget-exhausted—remains in the denominator. An unsupported prerequisite discovered after admission cannot become a retrospective intake exclusion.
3. **Separate first-attempt reporting**: record `first_attempt_outcome` separately from any later candidate rerun; retries never overwrite initial outcomes.
4. **Intervention taxonomy**: every human intervention after initial task submission is classified into one of the eight canonical categories from [acceptance-matrix.md](acceptance-matrix.md): `clarification`, `initial_grant`, `new_scope_decision`, `repeated_grant`, `reviewer_false_denial_or_unavailable`, `environment_repair`, `corrective_steering`, `operator_solution`.
5. **Independent verification**: completion requires an independent post-run verification command (`cargo test` / `just check` / `pnpm typecheck` / `pnpm check`), protected-path `git status` / `git diff` audit, and retained rollout/evidence reference.
