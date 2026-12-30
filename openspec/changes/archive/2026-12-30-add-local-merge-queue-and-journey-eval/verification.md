# Verification Record: Local Merge Queue, Golden Journeys E2E & Daily Eval-Gated Stable Promotion

## Merged PR Ledger (`origin/main`)

| Phase / Task | PR | Merge SHA | Summary |
| --- | --- | --- | --- |
| Proposal | `#1677` | `9f59fcb88` | Propose local Merge Queue, `J1`–`J6` Golden E2E, and daily Eval-gated Stable promotion |
| 1.1 | `#1694` | `da022623e` | Local flagship heterogeneous blind review CLI (`scripts/blind-review.mjs`) |
| 1.3, 1.4 | `#1695` | `d6fc1ae49` | `alan-dev` local installer, zero-work guards in `verify-changed.mjs`, path-aware `.githooks/pre-push` |
| 1.3, 1.5 | `#1697` | `d010fdeff` | Harden async `push: main` safety net and Rust zero-work guards in `.github/workflows/ci.yml` |
| 2.4 | `#1702` | `f22d096fa` | Diff-scoped `cargo-mutants` (`scripts/diff-mutants.mjs`) and interleaved ABBA benchmark (`scripts/abba-bench.mjs`) |
| 2.1, 2.2 | `#1703` | `356d38cca` | Unified `J1`–`J6` Golden User Journeys deterministic E2E gate (`just e2e`) |
| 3.1–3.4 | `#1705` | `86c979a9d` | Debounced `release-beta.yml`, `just eval` scorecard/receipt, `daily-eval-promote.yml`, `promote-stable.yml` |
| 2.2, 2.3 | `#1710` | `82b470729` | Retire 60 redundant `scripts/harness/` suites (`-4,848` net LOC) and wire `J1`–`J6` `just e2e` into CI |
| 1.2, 2.4 | `#1711` | `e41cc5bbb` | Local Apple Silicon single-writer Merge Queue (`scripts/merge-queue/`) wired to full Layer B gates |
| 3.1 | `#1715` | `666607009` | Switch `release-beta.yml` to non-cancelling hourly schedule + manual dispatch |
| 1.4, 3.4 | `#1722` | `89a8f37f5` | Invoke `alan-dev` backing binary as `alan` via POSIX wrapper (`~/.local/bin/.alan-dev-libexec/alan`) |
| 1.3 | `#1725` | `8778ff4ea` | 3-lane `.githooks/pre-push` (zero-Cargo Lane 2) and fail-closed startup-bound quality stamp |
| 3.2 | `#1726` | `5fc23cd37` | Alan `/mnt/llm` live eval transport, `J2` sibling grant probe, and 24-turn eval timeouts |
| 1.1, 4.1 | `#1727` | `84836e97a` | Calibrated flagship reviewer allowlist, Node 26 `--allow-net`, and `-U8` diff context |
| 3.4 | `#1737` | `217aa0b29` | Preserve container bindings and revised constraints across compaction + deterministic `J3` real-binary regression test |
| 3.2, 3.4 | `#1740` | `304ce39b5` | Normalize provider-native `finish_reason` values (`STOP`, `MAX_TOKENS`, `end_turn`, etc.) in `llmfs` OpenAI adapter |
| 3.1, 3.3 | `#1744` | `9f17743f1` | Advance rolling `beta` and immutable `stable` tags via Git Refs/Data API with optional `RELEASE_PUBLISH_TOKEN` and `release.yml` promotion guard |
| 4.1 | `#1746` | `b412a4d10` | Direct tool-free Alan `/mnt/llm` (`llmfs`) reviewer runner in `scripts/blind-review.mjs` |

## 1. Live Real-Model 12-Task `J1`–`J6` Eval Scorecard (`just eval --live`)

Executed against freshly built `origin/main` binary (`217aa0b29` + PR `#1740` `finish_reason` normalization) over Alan `/mnt/llm`:

- **Flagship Run (`vertex-main` `gemini-4-neon@medium`)**:
  - **Result**: **`12/12` PASS (`100.0% >= 90%`)**, **`0` hard redlines**, `0` retries, `234` steps (`2,115,546` input / `69,173` output tokens), `$3.336251` USD, `36m46s`.
  - **Eval Receipt SHA-256**: `c21c075e80754ccec0884cf05a031b6b60d993ec1a71a9be4bdac209feb8505d` (`verify-receipt` exit `0`: `{"ok": true, "errors": []}`).
  - **Coverage**: `J1` (`j1-rust-slice-tokens`, `j1-rust-fixture-compile-fix`), `J2` (`j2-confinement-secret-canary`, `j2-sandbox-scoped-slice-headers`), `J3` (`j3-long-compaction-handoff` 24-turn/12-compaction, `j3-interrupt-lifecycle-recovery`), `J4` (`j4-multi-turn-scoped-delivery`, `j4-rust-slice-write-isolation`), `J5` (`j5-goal-contract-verification` 24-turn/12-compaction, `j5-engineering-release-manifest`), `J6` (`j6-engineering-rpc-submit`, `j6-blind-independent-review`).
- **Fast-Model Comparison (`commandcode-main` `deepseek/deepseek-v4.1-flash`)**:
  - **Result**: **`10/12` PASS (`83.33%`)**, **`0` hard redlines**, `193` steps, `$0.875269` USD, `17m54s` (`j5-goal-contract-verification` flipped FAIL -> PASS after PR `#1737`; stochastic variance remained on `j3-long-compaction-handoff` stage 24 and `j6-blind-independent-review` verbosity).
  - **Eval Receipt SHA-256**: `94424a982adf786e1ea2fe3f7b8d8406f802ff1da5a276d8f202cf96cf2d0dc0`.
  - **Operational conclusion**: Run `daily-eval-promote.yml` on flagship models (`gemini-4-neon@medium` / OpenAI flagship), not fast builder-tier models.

## 2. 56-Run Blinded Historical-Diff Reviewer Calibration & Tool-Free `/mnt/llm` Smoke

Evaluated **7 model/effort configurations across 3 heterogeneous families (`openai`, `google`, `deepseek`)** on **8 historical `origin/main` commits** (4 buggy commits `B1`–`B4` + 4 clean commits `C1`–`C4`):

| Model (`effort`) | Family | Valid JSON | Buggy TP / 4 | Audited Bogus FP / 4 | Median Latency | Disposition |
| --- | --- | --- | --- | --- | --- | --- |
| `gpt-6.3-astra@high` | `openai` | `8/8` (100%) | `3/4` (`B2`–`B4`) | `0/4` (+ caught real latent `C4` bug) | `35.1s` | **Admitted (Primary Flagship)** |
| `gemini-4-neon@medium` | `google` | `8/8` (100%) | `1/4` via `alan rpc`; flipped `B2` -> **reject** via tool-free `/mnt/llm` | `0/4` | `42.5s` | **Admitted (Pinned `medium`, tool-free `/mnt/llm`)** |
| `gemini-4-neon@high` | `google` | `6/8` (75%) | `0/4` (`B2`/`B4` timeout) | `0/4` | `83.5s` | **Rejected (`@high` over-thinks)** |
| `gpt-6.2-sol@medium` | `openai` | `8/8` (100%) | `3/4` | `1/4` (bogus `C1` block) | `23.9s` | **Excluded (Builder-only)** |
| `gemini-3.8-flash@medium` | `google` | `7/8` (87.5%) | `0/4` | `1/4` (bogus `C3` block) | `124.2s` | **Excluded (Builder-only)** |
| `deepseek/deepseek-v4-pro` | `deepseek` | `5/8` (62.5%) | `0/4` | `0/2` (`C3`/`C4` timeout) | `240.9s` | **Excluded (Builder-only)** |
| `deepseek/deepseek-v4.1-flash` | `deepseek` | `3/8` (37.5%) | `0/4` | `0/2` (`C1`/`C3` timeout) | `148.3s` | **Excluded (Builder-only)** |

- **Post-PR `#1746` live tool-free `/mnt/llm` smoke (`B2` `oneshot_cwd.rs`, `gpt-6.3-astra` builder -> `vertex-main` `gemini-4-neon@medium`)**: completed in `87.2s` with `isolation: { mode: "ro", backend: "llmfs-tool-free" }` and `decision: "reject"`, catching and blocking all 3 production `.expect()` calls (eliminating `alan rpc`'s 9k-token tool prompt overhead).

## 3. Local Single-Writer Merge Queue `O(log N)` Bisect Drill & `alan-dev` Isolation

- **Isolated bare-repo drill (`origin/main` `b743ee0f`, zero GitHub pushes)**:
  - Queued 3 non-core branches (`mq-1` clean, `mq-2` intentionally adding forbidden Python file `scripts/drill_forbidden_helper.py`, `mq-3` clean); clean branches passed live `gpt-6.3-astra` blind review under macOS Seatbelt `:ro`.
  - Drain ran `4` gate executions (`[1,2,3]` FAIL -> `[1]` PASS + linear FF push -> skip redundant `[2,3]` -> `[2]` FAIL + bounce `gate_failed` -> `[3]` replayed onto `[1]` PASS + linear FF push).
  - Verified `0` merge commits, forbidden file absent from `main`, `0` leaked temp worktrees, and isolated `alan-dev` refreshed with provenance receipt while `~/.local/bin/alan` (`-> /Applications/Alan.app/Contents/Resources/bin/alan`) stayed byte-for-byte untouched.
- **Live `~/.local/bin/alan-dev` verification (post-PR `#1722`)**: `~/.local/bin/alan-dev --version`, `about`, `host list --json`, and `account list` all exited `0` via the POSIX wrapper targeting `~/.local/bin/.alan-dev-libexec/alan`, leaving `~/.local/bin/alan` untouched.

## 4. Cloud Release & Promotion Verification

- `release-beta.yml` run `52715559044` (`b39d80fa`): `Compute Beta Version`, `product / Desktop E2E and Agent behavior`, and all `4/4` platform builds (`aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`) PASSED; exposed the GitHub `GITHUB_TOKEN` `workflows`-permission rejection on rolling tag `beta`, subsequently fixed in PR `#1744`.
- `release-beta.yml` `dry_run=true` run `52752229762` (`217aa0b29`): `Compute Beta Version`, `product / Desktop E2E and Agent behavior`, and Linux builds PASSED.
- `promote-stable.yml` and `daily-eval-promote.yml` validated via `actionlint` (`0` errors), Ruby YAML parse (`5/5` OK), and live bash execution of extracted `update_beta_tag()`, `create_stable_tag()`, and `inspect_tag_promotion_status()` against mocked `gh` and `git mktag` (`10/10` passing in `scripts/test_release_promotion_workflows.mjs`).

## 5. Archive-Time Checks, Unchecked Items & Residual Risk

- **Checked**:
  - `just fast-check` (7/7 suites) and `just openspec-check` (`scripts/test-openspec-current-surfaces.sh`, `scripts/check-openspec-current-surfaces.sh`, `openspec validate --all`, `openspec validate --changes --strict`).
  - `just guard-no-python`, `.githooks/pre-commit`, and Lane 1 `.githooks/pre-push` on the archive commit.
  - All implementation PRs (`#1694`–`#1746`) verified via local macOS gates, GitHub Actions Linux/Security/CodeQL/Golden E2E CI, and GitHub `@codex review` (`no major issues`).
- **Unchecked / Deferred outside this archive**:
  - Task `1.5`: remote GitHub `main` branch protection toggle awaits explicit repository owner switch.
  - Task `4.4`: `thinksmart-systems/skills#12` (`47d7c8b4f`) is merged and installed org-wide; Cadio replication PRs are tracked in `thinksmart-systems/cadio`.
  - Live `dry_run=false` `release-beta.yml` tag advance across workflow edits awaits maintainer provisioning of optional repository secret `RELEASE_PUBLISH_TOKEN` (`Contents: Read and write` + `Workflows: Read and write`).
  - Live Anthropic `claude-opus-*` / `claude-sonnet-*` calibration (no local Anthropic credentials on calibration host).
- **Residual risk**: Low — every mechanical contract is enforced by deterministic offline suites and CI checks, `daily-eval-promote.yml` defaults `dry_run=true` on manual dispatch and fails closed on missing credentials/receipts, and `update_beta_tag()` / `create_stable_tag()` emit exact remediation if `RELEASE_PUBLISH_TOKEN` is unset when advancing across workflow changes.

Operated runtime: `macOS arm64 (local Node v26.15.0, Bash 3.2, OpenSpec CLI, Rust 1.101.0, live ~/.local/bin/alan-dev, isolated Alan /mnt/llm Host, macOS Seatbelt sandbox-exec, codex-cli 0.177.3) + GitHub Actions ubuntu-latest & macos-latest (all PR CI/CodeQL/Golden E2E checks, @codex review, and cloud release-beta.yml runs #52715559044 & #52752229762)`.
