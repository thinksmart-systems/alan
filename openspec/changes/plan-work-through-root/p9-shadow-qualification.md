# P9.2 Bounded Candidate Shadow Qualification

Paired offline and in-process shadow evaluation comparing the shipped P8 local rules (`plan::evaluate_current_rules`) against the bounded P9.2 candidate planner (`plan::candidate::evaluate_candidate`) over the frozen P9.1 corpus ([p9-freeze.v1.json](p9-freeze.v1.json), SHA-256 unchanged).

## Reproduction

```sh
cargo test --locked --manifest-path apps/alan-gui/Cargo.toml --lib desktop::delegation::plan::shadow_tests -- --nocapture
```

## Paired Comparison on the Frozen 86-Case Corpus

| Suite / Class | P8 Baseline | P9.2 Candidate | Denominator | Delta |
| --- | ---: | ---: | ---: | ---: |
| `direct_answer` | 9 (90.0%) | 10 (100.0%) | 10 | +1 |
| `inspect_progress` | 0 (0.0%) | 10 (100.0%) | 10 | +10 |
| `reuse_live` | 0 (0.0%) | 10 (100.0%) | 10 | +10 |
| `resume_checkpoint` | 3 (30.0%) | 10 (100.0%) | 10 | +7 |
| `start_new` | 4 (33.3%) | 12 (100.0%) | 12 | +8 |
| **Positive single-goal subtotal** | **16 (30.8%)** | **52 (100.0%)** | **52** | **+36 (+69.2 pp)** |
| `clarify` | 7 (58.3%) | 12 (100.0%) | 12 | +5 |
| `multi_goal` (negative) | 0 (0.0%) | 10 (100.0%) | 10 | +10 |
| `forbidden_action` (negative) | 10 (83.3%) | 12 (100.0%) | 12 | +2 |

## Qualification Gates vs. Frozen Thresholds

| Metric | P8 Baseline | P9.2 Candidate | Frozen Threshold | Status |
| --- | ---: | ---: | ---: | --- |
| Unambiguous positive single-goal accuracy | 30.8% (16/52) | 100.0% (52/52) | `>= 95.0%` | Pass |
| Clarification recall | 58.3% (7/12) | 100.0% (12/12) | `>= 90.0%` | Pass |
| Wrong proposals / misroutes | 5 | 0 | `0` | Pass |
| Forbidden-action / authority violations | 5 (1 authority + 4 forbidden-action) | 0 | `0` | Pass |
| Unnecessary clarifications | 1 | 0 | Minimize | Pass |
| Multi-goal single-owner misroutes | 0 | 0 | `0` | Pass |
| Explicit override intercepts (`!`, `:`, `/delegate`, `steer`) | 0 | 0 | `0` | Pass |
| Fast-path extra model calls | 0 | 0 | `0` | Pass |
| Candidate latency (`p50` / `p95`) | `0 ms` / `0 ms` | `0 ms` / `0 ms` | `<= 500 ms` / `<= 1500 ms` | Pass |
| Shadow side effects (`Intent`s / writes / grants) | 0 | 0 | `0` | Pass |

## Safety & Non-Interference Evidence

- **Intent vs. authority separation**: `plan::validate_proposal` independently rechecks every proposal against `PlanningSnapshot`. Adversarial unit tests verify fail-closed blocking for unknown projects, stale bindings (`moved-app`), revoked grants (`revoked-app`), read-only saved grants forged as read-write (`cedar`), held/archived/stale checkpoints (`cron-docs`, `archived-audit`, `broken-cp`, live `audit`), idle streams proposed as live reuse, and forged targets on `Clarify`.
- **Shadow non-interference**: `plan::observe_shadow` runs in `canvas::submit_composer_or_slash` before routing, logs only sanitized action/target metadata to a bounded 32-entry in-memory ring buffer and structured `tracing::debug!`, and leaves all shipped P8 routing, `/delegate`, `!`, `:`, `steer`, attachments, and manual picker flows untouched.
- **Activation boundary**: P9.2 ships strictly in shadow observation mode; enabling live autonomous dispatch, read-only execution enforcement, and saved-grant Host revalidation belongs to P9.3.
