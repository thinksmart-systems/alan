# Self-Eval Suite

> Status: current runner guide. Normative harness behavior lives in OpenSpec:
> [`runtime-harness-contract`](../../../openspec/specs/runtime-harness-contract/spec.md).

Self-eval compares `baseline` vs `candidate` profile behavior and emits a promotion report.

## Run Modes

1. `local`
   - Command:
     - `bash scripts/harness/run_self_eval_suite.sh --mode local`
   - Uses deterministic blocking autonomy scenarios.
   - Reports a gate mismatch without failing. Missing inputs still fail.
2. `ci`
   - Command:
     - `bash scripts/harness/run_self_eval_suite.sh --mode ci`
   - Uses deterministic blocking autonomy scenarios.
   - Fails with non-zero exit code when promotion gate checks fail.
3. `nightly`
   - Command:
     - `bash scripts/harness/run_self_eval_suite.sh --mode nightly`
   - Uses full autonomy scenario set (`run_autonomy_suite.sh` without `--ci-blocking`).
   - Intended for broader trend monitoring.

## Reproduce a comparison

Use a checkout with release history. Commit the candidate before running.
All modes compare the release commit pinned in
[`profile_regression.json`](../scenarios/self_eval/profile_regression.json)
with the local `HEAD` (the merge commit on pull request CI). A shallow clone
may need `git fetch --unshallow origin`. Missing or equal commits fail early.
To advance the baseline, review the release tag and its full commit ID together.

Both legs use the current evaluator and default fixtures against separate
committed source snapshots and cold Cargo targets. Uncommitted product edits
are excluded. The two checks exercise effect deduplication and escalation for
an unknown effect. Durations include compilation and cleanup. Use these
numbers only for harness cost. Product latency and model quality need
separate observations.

## Profile Fixtures

`run_autonomy_suite.sh` treats non-default `HARNESS_PROFILE` values as strict profile
selectors and requires per-profile fixture overrides under:

- `docs/harness/scenarios/profiles/{profile}/autonomy/*.json`
- `docs/harness/scenarios/profiles/{profile}/governance/*.json`

If an override is missing, the suite fails instead of silently falling back to default fixtures.

## Offline product probe

Run `python3 scripts/harness/probe_cli_mcp.py /absolute/path/to/alan` and
repeat with `--per-turn` for each trusted binary. Compare the JSON records.
The probe uses disposable homes and a loopback provider. An exit of zero
means observations were collected, including possible product failures.

## Artifacts

Generated under:

- `target/harness/self_eval/run.XXXXXX/` (the exact run directory is printed)

Key files:

1. `input_script.json` (scenario fixture snapshot)
2. `promotion_thresholds.env` (resolved threshold config)
3. `baseline/profile_metrics.json`
4. `candidate/profile_metrics.json`
5. `profile_regression_report.json` (comparison + gate checks)

Each profile retains `build-evidence/build.json` (source revision, command, exit
code and cleanup outcome) and `build-evidence/build.log`. Compiler output uses
`CARGO_INCREMENTAL=0` and is retired after the command exits if no consumer
remains. Interrupted runs keep diagnostics and any busy output for explicit
`just cache-clean` maintenance. Historical reports and changed worktrees are
never force-deleted by a later run.

## Threshold Configuration

Versioned config file:

- `docs/harness/self_eval/promotion_thresholds.v1.env`
