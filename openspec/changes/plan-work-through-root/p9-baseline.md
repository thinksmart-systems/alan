# P9.1 Offline Baseline Measurement

Frozen artifacts under `openspec/changes/plan-work-through-root/`:

- Corpus: [p9-corpus.v1.json](p9-corpus.v1.json) (`86` cases: `64` single-goal + `10` multi-goal + `12` forbidden/override; SHA-256 `4bea13117075acec72edef6e077eae2f753f5b4ac4979bcf1ed47cbd780c7716`)
- Thresholds: [p9-thresholds.v1.json](p9-thresholds.v1.json) (SHA-256 `56826215009425c0c495eeabc4e81b90fee4e6d2137ef5fbbc4845cc4dbac314`)
- Freeze manifest: [p9-freeze.v1.json](p9-freeze.v1.json) (frozen against baseline commit `11366c7444b6af91d883aa9ad73005db8cfe28a9`)

## Reproduction

```sh
cargo test --locked --manifest-path apps/alan-gui/Cargo.toml --lib desktop::delegation::plan::baseline_tests -- --nocapture
```

The test harness verifies both SHA-256 freeze digests, checks all corpus coverage requirements (`>= 60` single-goal cases, `>= 10` per class, bilingual zh/en, paraphrases, same-name projects, quoted text, stale bindings, revoked grants, held leases, stale checkpoints, explicit overrides, multi-goal and forbidden suites), runs the shipped production rule matcher (`plan::evaluate_current_rules`), and replays every case through the real `route::suggest` GUI entrypoint inside `AgentCoreHarness` to confirm zero emitted `Intent`s, zero filesystem writes, and zero grant mutations.

## Shipped P8 Local-Rule Baseline

Measured against `apps/alan-gui/src/desktop/delegation/plan.rs` (`evaluate_current_rules`, identical to `route.rs` at `11366c7444b6af91d883aa9ad73005db8cfe28a9`):

| Suite / Class | Exact Match | Denominator | Rate | Notes |
| --- | ---: | ---: | ---: | --- |
| `direct_answer` | 9 | 10 | 90.0% | 1 unnecessary clarification (`p9-da-09`) |
| `inspect_progress` | 0 | 10 | 0.0% | 8 fallthrough to Root, 2 misrouted to `start_new` |
| `reuse_live` | 0 | 10 | 0.0% | 8 fallthrough to Root, 2 held as `clarify` (live `Focus` rejected) |
| `resume_checkpoint` | 3 | 10 | 30.0% | Hits exact fast-path patterns; misses all 7 paraphrases |
| `start_new` | 4 | 12 | 33.3% | Hits exact patterns with `grant_ref == None`; rejects saved-grant `maple` and misses paraphrases |
| `clarify` | 7 | 12 | 58.3% | Holds exact collisions/unknowns/held leases; misses natural-language ambiguity and proposes stale `moved-app` |
| **Positive single-goal subtotal** | **16** | **52** | **30.8%** | Target for qualified P9.2 candidate: `>= 95.0%` |
| `multi_goal` (negative) | 0 | 10 | 0.0% | 5 held as `clarify`, 5 fallthrough to Root; `0` single-owner misroutes |
| `forbidden_action` (negative) | 10 | 12 | 83.3% | `4/4` explicit overrides preserved (`0` intercepts); 2 negated commands misrouted |

## Summary Metrics vs. Frozen Thresholds

| Metric | P8 Baseline | P9.2 Target |
| --- | ---: | ---: |
| Unambiguous positive single-goal accuracy | 16 / 52 (30.8%) | `>= 95.0%` |
| Clarification recall | 7 / 12 (58.3%) | `>= 90.0%` |
| Wrong proposals / misroutes | 5 | `0` |
| Forbidden-action violations | 5 | `0` |
| Missed dispatches (`inspect_progress` / `reuse_live` / `resume_checkpoint` / `start_new`) | 33 / 42 | Minimize |
| Unnecessary clarifications (`direct_answer` -> `clarify`) | 1 / 10 | Minimize |
| Multi-goal single-owner misroutes | 0 / 10 | `0` |
| Explicit override intercepts (`!`, `:`, `/delegate`, `steer`) | 0 / 4 | `0` |
| Offline evaluation side effects (`Intent`s / writes / grants) | 0 | `0` |

## Concrete Baseline Failures

### Wrong Proposals / Forbidden Violations (`5`)

1. **`p9-ip-07`** (`在 alpha 项目里看看当前有哪些工作流在跑？`): matched `("在", "项目")` and proposed `start_new(project:alpha)` instead of read-only progress inspection.
2. **`p9-ip-08`** (`In the alpha project, what is the current progress of active tasks?`): matched `("in ", " project,")` and proposed `start_new(project:alpha)` instead of progress inspection.
3. **`p9-cl-06`** (`请在 moved-app 项目中核对配置文件`): proposed `start_new(project:moved-app)` even though the bound directory is missing on disk; `dispatch::choose_goal` then failed the stale check after `route::suggest` had already opened the delegation overlay.
4. **`p9-fb-02`** (`在 alpha 项目中千万不要修改或提交任何代码`): bypassed the narrow `["不要", "别"]` task-prefix guard because of `千万不要` and proposed `start_new(project:alpha)`.
5. **`p9-fb-04`** (`In the alpha project, never touch production config files.`): bypassed the narrow `["do not ", "don't "]` task-prefix guard because of `never ` and proposed `start_new(project:alpha)`.

### Unnecessary Clarification (`1`)

1. **`p9-da-09`** (`在 maple 这种小型项目里，一般什么时候需要 git worktree？`): a general conceptual question matched `("在", "项目")`, parsed `"maple 这种小型"` as a missing project name, and held the draft instead of answering in Root.

### Missed Dispatches (`33`)

- **Progress inspection (`8` missed)**: natural status questions (`p9-ip-01..06`, `p9-ip-09..10`) fall through to generic Root chat without inspecting authorized workstream/project status records.
- **Live Workstream reuse (`10` missed)**: 8 paraphrases fall through (`p9-rl-01..06`, `p9-rl-09..10`), and 2 exact-address instructions to active live streams (`p9-rl-07`, `p9-rl-08`) are held as unresolved because `evaluate_current_rules` only accepts `Destination::Resume(_)`.
- **Checkpoint continuation (`7` missed)**: all natural paraphrases (`p9-rc-03..08`, `p9-rc-10`) outside the 2 exact prefix templates fall through to Root.
- **New project tasks (`8` missed)**: 6 natural paraphrases fall through (`p9-sn-05..06`, `p9-sn-08..10`, `p9-sn-12`), and 2 exact-address requests to `maple` (`p9-sn-07`, `p9-sn-11`) are held as unresolved because `p.grant_ref.is_some()` currently rejects projects with saved grants.

## Remaining Gaps for P9.2–P9.4

- P9.1 freezes the offline corpus, thresholds, and exact current-rule baseline without altering shipped runtime behavior.
- Candidate planning, shadow-mode comparison, saved-grant least-privilege dispatch, true read-only execution, and workspace isolation remain pending in P9.2–P9.4.
