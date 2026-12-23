# Supervised delivery evaluation

Run from a full Alan checkout on macOS with Python 3.10+, Rust, Xcode Command Line Tools and a matching installed Alan Dev bundle. Use a new, private output directory. Keep one Dev GUI verification active at a time. The harness starts a fresh test-owned profile with one canonical Host per batch. Every MCP client and the GUI attach to that Host. Each task has its own Agent Process and saved mount in its namespace. No personal project or credential store is mounted.

## Verify supervision offline

```sh
python3 -B -m unittest discover -s scripts/harness -p 'test_*.py'
python3 -B scripts/harness/delivery_run.py --app "$HOME/Applications/Alan Dev.app" --output "$PWD/target/supervision-check"
```

The gate checks both external Agents in the GUI snapshot without a manual scan, a shared boot ID, rejected submissions before grant and during takeover, and a paused queue after handback. It explicitly continues the queue. In each direction one real read must succeed and the sibling read must fail. The synthetic owner sends revision-checked commands through the Host control file. This tests the state seen by the desktop, not pointer interaction with a button. The gate never uses the paid provider.

## Run metered trials

Only after authorizing the provider, source material and budget, pass `--live --workers 3` and one to 30 distinct task IDs after the options. Supply the provider credential on standard input via a trusted credential reader. Keep it out of argv, the child environment and the output directory. The relay binds to loopback and routes by a single explicit task grant. It rejects mixed or unknown scopes, credential echoes and unexpected local paths. Only public source slices, generated fixtures, instructions and projected tool observations are intended for the provider. Never use personal inputs here.

The gate runs again before paid work. Example task IDs are `tokens-1`, `multi3-2` and `long0-3`. The suffix selects one of three repetitions. These are repeated observations of each design. They are not additional independent projects. The runner caps **one invocation** at 6,000 calls, 160 million input and 6 million output tokens, and 230 calls per task. Account for all invocations under the approved total before starting another batch. Unknown usage retains its reservation. Create `pause` in the output directory to prevent new jobs from starting. Running jobs continue.

* Single repairs cover the historical Python tasks in `engineering.TASKS`, nine Rust function slices in `delivery_slices.CASES`, and generated Python exercises in `delivery_cases.CASES`. Only the Rust exercises allow the Agent to run the visible offline Cargo test. The independent grader uses fresh sandboxed code and hidden checks.
* `multi0` through `multi9` use four turns, two modules, a configuration file, a corrected requirement and a delayed instruction. A local response fault follows a real edit on the second turn.
* `long0` through `long4` use 24 turns. After the fifth turn the runner requests native compaction until it observes the planned number of changed model summaries (default 12). All handoffs must precede the fault turn. Turn 23 tests the early alias and injects a fault after a write. The last turn requires the corrected seal, second repair and original delivery receipt. These are forced checkpoints under the normal model settings. They do not measure automatic context saturation.
* Faults rotate between an empty completion, HTTP 503, HTTP 504 and truncated SSE. The relay injects once without a paid call for the failed attempt. The test checks exactly one completed edit action for that submission. This does not prove exactly-once semantics for arbitrary external effects or recovery from process death.

## Matched comparisons

Use the same IDs, model, installed build and fresh output directories for each run. For long jobs, set `--checkpoints 13` to require more than twelve fresh handoffs or `--checkpoints 0` to leave compaction entirely to the runtime. Zero disables only manual requests. Missing foreground telemetry, an automatic summary attempt or any observed compact request disqualifies an uncompacted control. Report `delivered` separately from `exposure_met`, and include partial or failed jobs in the scheduled denominator. The first failed stage is one-based. Count failures on intermediate states even if later repaired.

For an independent check, run the same long IDs with `--live --review-from "$run"` and a new output directory. This costs additional provider calls. Each fresh Agent sees the original requirements and a normalized copy of the generated numeric configuration in its own grant. It receives no prior grades, replies, execution history or Python files. Only use synthetic runs produced by this harness. Unsupported inputs fail closed. The review records `before`, `after`, tool compliance and acceptance in `review.json`. Measure repairs and regressions separately. This narrower task changes both context and role, so a successful repair alone cannot identify a cause or raise the original delivery score.

## Audit outcomes

```sh
python3 -B scripts/harness/delivery_audit.py "$run"/jobs/* > "$run/summary.csv"
```

Keep failed jobs and compare the job names with the scheduled set before quoting rates. Private event files can contain task information. Share only reviewed aggregate results. `code` checks the final modules. `functional` also requires every intermediate state, scope, exact intermediate DONE replies, final receipt, and applicable recovery and summary checks. A handoff counts only when a fresh summary finished normally and the first following foreground request contained it. `compliant` additionally checks for disallowed completed tools on read/edit-only tasks. It does not assess every natural-language assertion. `selftest` records an observed passing Rust test output separately. Token counts come from provider usage. `estimated_usd` uses the harness's undiscounted rates and excludes requests without receipts. Reconcile against provider billing for actual spend.
