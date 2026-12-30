# Alan Harness

The harness runs repeatable end-to-end and evaluation checks over Alan's real
compiled binaries, OS sandbox, compaction/recovery boundaries, multi-stream
isolation, Quartermaster mounts, and companion GUI. Normative requirements live
in the OpenSpec `runtime-harness-contract` and `repository-quality-gate`
capabilities (`openspec/specs/runtime-harness-contract/spec.md`,
`openspec/specs/repository-quality-gate/spec.md`) and the archived design record
`openspec/changes/archive/2026-12-30-add-local-merge-queue-and-journey-eval/design.md`.

Use Node.js 24 for the `.mjs` runners. Deterministic gates run with local mock
providers unless an evaluation command explicitly opts into a live provider.

## Canonical deterministic gates (`J1`–`J6`)

```bash
just e2e                           # All Golden User Journeys (J1-J6)
just e2e --journey J1,J2           # Focused local journey subset
just product-gate                  # macOS native GUI + Host + MCP gate
just repo-worker-smoke             # Repo-coding package smoke loop
```

- `scripts/run-golden-e2e.mjs` builds `alan` (and `alan-gui` on macOS when `J6`
  runs) once against the warm Cargo target directory, executes curated
  real-binary tests for `J1`–`J6` with zero-work guards (`--no-tests=fail`),
  and writes a structured receipt to `target/harness/e2e/receipt.json`.
- `scripts/harness/joint_recovery.mjs` exercises real-binary Host interrupt,
  compaction, reboot, and rollout-resume non-replay (`J3`).
- `scripts/harness/probe_cli_mcp.mjs` exercises cross-OS real `alan mcp-serve`
  stdio supervision and confinement boundaries (`J2` / `J6`).
- `scripts/harness/delivery_lab.mjs --goal-smoke <alan-binary>` verifies
  independent artifact goal checks (`alan goal create/show/revise`) offline.
- `scripts/harness/product_gate.mjs` exercises the macOS companion GUI,
  canonical Host lifecycle, and scoped MCP supervision (`J6`).
- `scripts/harness/workstation_cli.mjs` exercises real workstation CoW disk
  recovery (`J4`).

## Real-model evaluation substrate

- [Supervised delivery evaluation](../../scripts/harness/delivery.md)
  (`scripts/harness/delivery_run.mjs`, `delivery_cases.mjs`,
  `delivery_slices.mjs`, `delivery_sequence.mjs`, `delivery_grade.mjs`,
  `delivery_audit.mjs`, `delivery_goal.mjs`, `delivery_review.mjs`):
  multi-worker trial engine (`multi0–9`, `long0–4`, fault injection, token and
  USD caps, and blind review).
- [Engineering replay](../../scripts/harness/engineering.mjs) and
  [engineering_grade.mjs](../../scripts/harness/engineering_grade.mjs):
  historical Alan maintenance snapshots (`rpc`, `checkout`, `release`) graded
  inside a deny-default sandbox.
- `scripts/harness/repeated_development_fixtures.mjs`: disposable Rust fixture
  builder for the five `runtime-harness-contract` repeated-development families.

## Current invariants

- tool loops must not duplicate irreversible effects;
- recovery evidence is read from rollout/checkpoint owners;
- OS sandbox and mount confinement boundaries cannot be bypassed;
- compaction preserves tape state and exposes durable attempt evidence;
- repo-coding and coding-steward checks keep workspace and child Process
  boundaries explicit;
- failures remain attributable to a concrete engine, policy, tool, persistence,
  or harness layer.

## Extend a method on macOS

With the toolchain in [the desktop guide](../../apps/alan-gui/README.md),
build the GUI and run the following with paths to the two built binaries.
The script requires a new package destination below an owned directory.

```sh
cargo test --locked --manifest-path apps/alan-gui/src/method/Cargo.toml
scripts/build-personal-methods.sh "$scratch/personal-methods"
node scripts/harness/extend_methods.mjs "$alan" "$gui" "$scratch/personal-methods"
```

The default is a scripted repair through a disposable Alan Host, real
Quartermaster Tool, compiler and independent GUI verifier. It checks a rejected
example, two successful inputs, teardown, a new caller and a read-only Goal.
It makes no claim about model intelligence.

For a separately authorized live trial, freeze those binaries and the package
before choosing the problem. Append `--live commandcode-main` or
`--live chatgpt-main` and pipe a private synthetic test document on stdin
with `goal` (text), `input` (public example) and `cases` (at least four
withheld objects with `input` and `want`). Keep it outside the author grant.
The relay uses the selected account via the installed Host. Allow up to
16 requests per trial. Only the prompt, public tool and author conversation
go to the model. Keep failures as well as receipts and count a trial only
when the tested source and independently rebuilt revision match.

Pass `--proposal <new-file>` to retain the accepted synthetic reply for
desktop replay. It is written exclusively after the independent Goal passes.
Keep it outside the project and delete it when the replay finishes.

To replay an accepted answer on desktop, use a synthetic task compatible
with the work projection (two test rows with opposite `unknown` values).
The test inserts the accepted text into a synthetic Tape after attaching
a reviewed copy. It exercises the mounted reply action, background build,
comparison, local acceptance, Quick Open, disk reload and undo.

```sh
ALAN_TEST_METHOD_REPLY="$reply" cargo test --locked --manifest-path apps/alan-gui/Cargo.toml --lib -- --ignored desktop_admits_a_tested_rust_reply_only_after_review_and_can_undo
```
