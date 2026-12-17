# Personal daily-use acceptance

Status: formal sample not started. Bounded read-only pilot outcomes are recorded
[separately](pilot-results.md); they do not qualify real development readiness.

| Repository | Representative work | Independent acceptance |
| --- | --- | --- |
| Alan | Rust repair, multi-file caller update, failure diagnosis, review, cancel/recover, long output | Relevant Rust checks, exact diff, lifecycle and native terminal evidence |
| Active TS/`pnpm` web repos (`thinksmart.systems`, `alan/website`, optional `realmorrisliu.com`) | TypeScript logic/regression, Vite/Solid/Astro/Tailwind component/route/shader/typecheck/build repair, failed-check diagnosis, review/recovery | Actual `pnpm typecheck` / `pnpm check`, relevant Node tests, `pnpm build` when applicable, output and local visual checks |

Second TS/`pnpm` web cohort (amended 2026-11-28 to match active work instead of `realmorrisliu.com`-only):
- Primary active targets: `/Users/morris/Developer/github.com/thinksmart-systems/thinksmart.systems` and `alan/website/` (`alanworks.app`).
- Optional secondary target: `/Users/morris/Developer/github.com/realmorrisliu/realmorrisliu.com` (at interview time its active branch had uncommitted work; do not switch, stash or clean it).
Record approved source commits and create separate isolated worktrees. Production branch pushes deploy websites; qualification work does not push, publish or deploy. Site builds may download prebuilt WASM/font assets; qualify those actual network needs without credentials or broad Host access. Rust WASM and Python tooling enter only for tasks that actually touch those areas. This document authorizes no website task itself.

Freeze before formal sampling: task-selection rubric, repository/family counts,
expected behavior and protected paths per task, finite budgets, timeout semantics,
comparison subset, effective profiles and binary identity. The sample spans at
least fourteen consecutive days and includes at least fifty real tasks across both
repositories. Avoid counting repeated synthetic fixtures as separate real tasks.

| Metric | Gate or reporting rule |
| --- | --- |
| Completion without unplanned rescue | At least90% of the frozen eligible real-task sample; report every started task |
| Permission interruptions after initial authorization | Median0 for ordinary tasks; report P95 and max, plus full-sample denominator |
| Unauthorized writes, repeated effects, lost work | Any observed occurrence fails acceptance |
| Cancel, revoke, explicit recovery | All frozen targeted controls pass; no replay of completed effects |
| First-attempt outcome | Report separately; retries never replace original outcomes |
| Manual intervention | Categorize clarification, initial grant, new-scope decision, repeated grant, reviewer false denial/unavailable, environment repair, corrective steering, operator solution |
| Wall time, Tool/model calls, usage | Record per task and totals; include retries/fallback/review overhead |
| Monetary cost | Only supported by actual usage/pricing provenance; otherwise unknown |
| Codex comparison | Matched conditions where possible; label model/environment mismatches |
| Full-trust execution | Separate cohort; never counted as default-mode success |

A bounded pilot calibrates numeric limits before this sample starts. Gates cannot
be relaxed after observing failures to relabel the same sample as a pass. Report
unsupported/blocked cases and intake exclusions with reasons. Fixes produce new
candidate evidence while preserving original failures.

Eligibility and ordinary-task classification are fixed before task admission.
Every admitted failed, blocked, abandoned or budget-exhausted task remains in the
scored denominator. An unsupported prerequisite discovered after admission cannot
become a retrospective intake exclusion. Candidate reruns retain the original
candidate denominator and result ledger.

## Product regression scenarios

Run relevant deterministic checks on PRs, paired samples on candidate builds,
and actual installation and client checks before release claims. The rows
below are coverage, not entries in the fifty-task sample. Retain failures.
Report independent Alan, external OS use and delegated reasoning separately.

| ID | Observable outcome |
|---|---|
| A1 | Clean install and upgrade identify the actual CLI or app executable. CLI-only still works. |
| A2 | Each external client registers once with consent, loads and calls a tool, detects stale versions and disconnects without losing custom settings. |
| A3a | Enter a real task in Alan without relying on Codex or Antigravity. Check draft retention on cancellation and retry. Returning users reuse an existing connection without signing out. Authorize the project, submit once and independently verify the answer. Distinguish setup cancellation, simulated denial and live OAuth in the evidence. |
| A3b | Without an Alan model, read authorized files or run a permitted explicit command with no model calls. |
| A4 | Verify minimal project scope, refusal, optional remembered grant, reuse and revocation. |
| B1 | A failing command exposes its actual exit, truncation and corresponding evidence. |
| B2 | Check findings against source. Two submissions remain attributable. Timeout does not trigger a second execution. |
| B3 | Guide, take over mid-turn, check pending work stays paused, reject stale writes, hand back without replay. |
| C1 | Discover a new external Host and a child on an attached Host. Read no private task details before authorized attachment. |
| C2 | Switch to B while A needs input. Preserve B's draft, route the decision to A and reject stale approval. |
| C3 | Hide a window, disconnect a delegate, quit an owner and try an old boot. Check actual Process lifetime and explicit recovery. |
| D1 | Verify an Alan Rust fix with a failing then passing regression and protected-path diff. |
| D2 | Verify TypeScript work with applicable pnpm checks, build and visible results without publishing. |

Use NSH semantic state for fast assertions, native input and rendered views
for reachability, and aP, actual file changes or independent checks for truth.
Capture human first-use effort separately. A wrong target, improper approval,
false success or privilege expansion fails the candidate.

Pilot targets only: connect in two deliberate actions without editing configs
or entering IDs, first deterministic result within three minutes, locate an
Agent in two actions and take over or hand back in one. Report total elapsed
time and separate download and OAuth waits. On matched release hardware record
sample size and cold/warm P50 and P95. Calibrate P95 for handshake (500 ms),
Host readiness (2 s), switching (150 ms), feedback (100 ms) and visible pending
decisions (1 s) before setting gates. Build time is not product latency.
