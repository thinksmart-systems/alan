# Verification Record: Read-Only `aP` Codemode and Host-Observed Dynamic Context Taint (Phase 1)

## Merged PR Ledger (`origin/main`)

| Phase / Task | PR | Merge SHA | Summary |
| --- | --- | --- | --- |
| Proposal | `#1743` | `f3bbc570e` | Three-phase `aP` codemode roadmap and Phase 1 OpenSpec proposal/design/specs |
| 1.1–1.3 | `#1748` | `0beec6786` | Host-owned `ToolExecutionObservations` side-channel and fail-closed dynamic taint wiring |
| 2.1–2.5, 3.1–3.4 | `#1758` | `c8633b722` | Zero-authority OS-confined QuickJS (`quickjs-jit` interpreter-only) worker subprocess, Host `aP` broker, `CodemodeTool`, redaction, embed-footprint check, and Seatbelt/Landlock E2E tests |
| 4.1 | `#1760` | `d3a80b3bf` | Deterministic 10-scenario multi-tree `aP` A/B benchmark (`S01`–`S10`) exercising the real confined `alan __codemode-worker` binary |

## 1. Deterministic 10-Scenario A/B Benchmark (`#1760`, `d3a80b3bf`)

Executed via `crates/alan/tests/codemode_e2e_test.rs` (`codemode_ab_benchmark_over_multi_tree_ap_namespace`) across 6 mounted `aP` trees (`S01`–`S10`), comparing dependency-DAG-batched discrete read-only tools (`list_dir`/`read_file`/`glob`/`grep`) against single-turn `codemode` executing inside the real OS-confined `alan __codemode-worker` subprocess:

- **Turns (optimal baseline waves vs. single-turn `codemode`)**: `35 -> 10` (`-71.4%`).
- **Serialized Tape bytes (request + response symmetrically on both arms)**: `251,487 B -> 17,531 B` (`-93.0%`).
- **Exact answer parity**: `10/10` (`100.0%`).

## 2. Bounded Live-LLM A/B Evaluation (Task 4.2)

### Methodology

- **Binary under test**: Freshly built `alan` binary compiled from `origin/main` (`d3a80b3bf`, `cargo build --locked -p alan --bin alan`, binary `SHA-256: 075906f697bc6c2b59ce12d85123e1b75b34acc0560e154eb0bbb2b87e7444fd`), verified with `codemode` registered in `turn_context.tools` on all 12 trials and real macOS Seatbelt (`/usr/bin/sandbox-exec`) confinement active for `alan __codemode-worker`.
- **Live model & provider profile**: `commandcode-main` (`openai_chat_completions_compatible`), model `deepseek/deepseek-v4.1-flash` (`chatgpt-main` remained `invalid_grant` requiring interactive browser login; `vertex-main` returned HTTP `404 Not Found`; no credentials were modified or printed).
- **Isolation & zero store mutation**: Each `(task, arm)` trial booted a fresh isolated `alan host serve --isolated --no-resume-update --state-dir <tmp> --cwd <fixture>` instance with disposable project fixtures under `$TMPDIR` and submitted one turn via `alan ns submit --wait --json`. `~/Library/Application Support/Alan/{Host Store,System Store}` modification timestamps remained identical before and after the run (`Host Store`: `Dec 25 15:18:07 2026`; `System Store`: `Dec 25 22:24:09 2026`), and all temporary state/fixture directories were removed immediately after metric extraction.
- **Arm fairness**: Identical prompts, JSON schemas, and deterministic ground truths across both arms.
  - **Arm A (Baseline)**: Instructed to use only discrete read-only tools (`list_dir`, `read_file`, `glob`, `grep`; no `codemode` or `bash`).
  - **Arm B (Treatment)**: Neutral constraint (`Do NOT use bash`) without forcing `codemode`, testing organic selection driven by `runtime_base.md` and tool descriptions.
- **Tape byte & token accounting**:
  - **Request bytes**: Exact UTF-8 bytes of serialized assistant `tool_requests` (`{ name, arguments }`, including full JS `code`) from the isolated rollout JSONL.
  - **Response bytes**: Exact untruncated tool output bytes from `/agent/root/actions/<id>/output` (excluding boot-time `cd` and reflecting `tool_payload_for_tape`'s `30,000 B` inline threshold). Measuring directly from `/agent/root/actions/<id>/output` avoids the `512`-character string truncation applied by `build_durable_tool_payload` in durable rollout JSONL, which otherwise under-counts `read_file` payloads relative to nested JSON objects.
  - **Tokens**: Exact provider-reported `input_tokens`, `output_tokens`, and final `context_tokens` from `/agent/root/machine/ui/usage`.

### Per-Task Live A/B Results (`deepseek/deepseek-v4.1-flash`, `commandcode-main`)

| Task | Category | Arm A Turns (Rounds) | Arm B Turns (Rounds) | Arm A Calls | Arm B Calls (`codemode`) | Arm A Tape Bytes (Req+Resp) | Arm B Tape Bytes (Req+Resp) | Tape Delta | Arm A Input / Peak Ctx Tok | Arm B Input / Peak Ctx Tok | Match (A / B) | Latency (A / B) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | ---: |
| `T1_mnt_catalog_and_trees` | Multi-`/mnt/*` (flat) | 2 (1) | 2 (1) | 7 | 4 (0) | 17,380 B | 9,315 B | `-46.4%` | 26,447 / 16,448 | 23,378 / 13,408 | PASS / PASS | 9.1s / 9.2s |
| `T2_mnt_llm_drivers_audit` | Multi-`/mnt/*` (2-hop) | 3 (2) | 2 (1) | 11 | 1 (1) | 7,907 B | 5,956 B | `-24.7%` | 33,290 / 13,022 | 21,742 / 11,756 | PASS / PASS | 16.2s / 9.4s |
| `T3_man_and_catalog_cross_check` | `/man` + `/mnt/*` (3-hop) | 4 (3) | 3 (2) | 8 | 2 (2) | 15,506 B | 7,893 B | `-49.1%` | 57,616 / 16,702 | 35,229 / 13,079 | PASS / PASS | 20.8s / 18.4s |
| `T4_project_service_config_correlation` | Multi-file JSON (14 files) | 3 (2) | 3 (2) | 15 | 2 (2) | 33,929 B | 18,818 B | `-44.5%` | 43,876 / 21,916 | 40,776 / 15,718 | FAIL¹ / PASS | 18.0s / 19.4s |
| `T5_project_import_graph_audit` | Import graph (16 `.rs`) | 5 (4) | 4 (3) | 19 | 3 (2) | 43,290 B | 29,910 B | `-30.9%` | 84,397 / 26,155 | 59,363 / 20,398 | PASS / PASS | 28.5s / 32.0s |
| `T6_security_todo_and_catalog_join` | Cross-tree join (25 files) | 3 (2) | 4 (3) | 14 | 6 (1) | 18,042 B | 15,630 B | `-13.4%` | 41,465 / 17,094 | 54,196 / 15,779 | PASS / PASS | 19.3s / 23.8s |
| **Total (All 6 tasks)** | **6 tasks** | **20 (14)** | **18 (12)** | **74** | **18 (8)** | **136,054 B** | **87,522 B** | **`-35.7%`** | **287,091 / 111,337** | **234,684 / 90,138** | **5/6 vs 6/6** | **111.9s / 112.1s** |
| **Subset (`T2`–`T6`, `codemode` invoked)** | **5 multi-hop tasks** | **18 (13)** | **16 (11)** | **67** | **14 (8)** | **118,674 B** | **78,207 B** | **`-34.1%`** | **260,644 / 94,889** | **211,306 / 76,730** | **4/5 vs 5/5** | **102.8s / 102.9s** |

¹ On `T4`, Arm A (Baseline) mis-sorted `high_timeout_owners` by hand (`["team-comms", "team-commerce", "team-platform"]` instead of `["team-commerce", "team-comms", "team-platform"]`), whereas Arm B computed exact lexicographical ordering deterministically in QuickJS. All other 5/6 tasks achieved exact A/B answer parity (`5/6` parity only because Arm B was right and Arm A erred on `T4`).

### Aggregate Live Metrics & Error / Rescue Summary

- **Constraint adherence**: `0` constraint violations across all 12 trials (`bash` never called; Arm A never called `codemode`).
- **Organic `codemode` selection**: `5/6` tasks invoked `codemode` organically (`T2`–`T6`); on flat 1-hop `T1`, Arm B stayed on parallel `read_file`/`list_dir` in 1 round, matching `runtime_base.md` guidance.
- **Tool call reduction**: `74 -> 18` (`-75.7%` across all 6 tasks; `67 -> 14`, `-79.1%` on `T2`–`T6`).
- **Live Tape tool bytes (Request + Response)**: `136,054 B` (`6,355 B` req + `129,699 B` resp) -> `87,522 B` (`6,964 B` req + `80,558 B` resp), a **`-35.7%`** reduction (`-48,532 B`). Durable rollout response bytes dropped similarly (`60,457 B -> 33,575 B`, `-44.5%`).
- **Token & context pressure reduction**:
  - Total reported input tokens: `287,091 -> 234,684` (`-18.3%`, `-52,407` tokens).
  - Total reported output tokens: `7,942 -> 6,646` (`-16.3%`, `-1,296` tokens).
  - Peak final `context_tokens` (sum across 6 tasks): `111,337 -> 90,138` (`-19.0%`, strictly lower on `6/6` tasks).
- **LLM turn reduction**: `20 -> 18` total LLM turns (`-10.0%`; tool-bearing rounds `14 -> 12`, `-14.3%`).
- **JS syntax/runtime error & rescue rate**:
  - **Primary 6-task run (v2)**: `0 / 8` `codemode` call errors (`0.0%`), `0 / 6` unrecovered failures (`0.0%` rescue rate), `6 / 6` (`100%`) exact ground-truth accuracy.
  - **Preliminary 6-task calibration run (v1, same binary & model)**: `1 / 14` `codemode` calls hit `CODEMODE_CALL_LIMIT` (`64` `aP` calls while walking `/man` on `T3`), which the model self-corrected on its next turn (`100%` self-correction rate, `0 / 6` rescue rate, `6 / 6` exact A/B parity). That calibration run also empirically verified least-privilege parity on `/mnt/llm/accounts`: both `list_dir` and `codemode` observed `0` accounts inside the confined Agent Process namespace (matching `TOOL_READ_ONLY_SYSTEM_PREFIXES`).
- **Wall-clock latency**: `111.9s` (Arm A) vs. `112.1s` (Arm B) (`+0.25%` overall parity; Seatbelt QuickJS worker runs took `115 ms–807 ms`, with `T2` cutting wall-clock latency by `-42.0%` from `16.2s` to `9.4s`).

### Phase 2 Entry Assessment (`add-codemode-proposals-and-intelligence`)

- **What is proven**: Phase 1 `codemode` operates reliably under real macOS Seatbelt confinement, preserves Process least-privilege mounts and dynamic context taint, eliminates in-context sorting/aggregation slips (`6/6` vs. `5/6` exact match), cuts tool calls by `-75.7%`, live Tape tool bytes by `-35.7%`, reported input tokens by `-18.3%`, peak context tokens on `6/6` tasks (`-19.0%`), and LLM turns by `-10.0%`, with `0%` rescue rate.
- **Honest gaps to address before unlocking Phase 2 implementation**:
  1. **Sample size vs. `design.md` exit criterion**: `design.md` specified `>= 10` live multi-tree/multi-file exploration tasks for the Phase 2 gate; this bounded run evaluated `6` live tasks (complementing the `10`-scenario deterministic suite `S01`–`S10` in `#1760`). Expanding the live suite to `>= 10` tasks—and adding a flagship model run (`gpt-6.3-astra` / `gemini-4-neon`) once `chatgpt-main` / `vertex-main` auth is restored—should precede Phase 2 code edits.
  2. **Exploratory multi-call habit on fast builder-tier models**: On `T4`/`T5`, `deepseek/deepseek-v4.1-flash` issued 2 `codemode` calls (first inspecting raw data, then reducing) rather than one single reduction script, capturing only part of the `-71.4%` turn / `-93.0%` byte ceiling measured in deterministic `S01`–`S10`. Tightening `codemode` prompt guidance to reduce inside the first script is a low-cost improvement ahead of Phase 2.

## 3. Archive-Time Checks, Unchecked Items & Residual Risk

- **Checked**:
  - Synced canonical `openspec/specs/ap-codemode/spec.md` and merged the two dynamic-taint and zero-authority worker confinement requirements into `openspec/specs/os-boundary-security/spec.md` without removing or altering existing requirements.
  - Archived change under `openspec/changes/archive/2026-12-31-add-readonly-ap-codemode/`.
  - Ran `just openspec-check` (`scripts/test-openspec-current-surfaces.sh`, `scripts/check-openspec-current-surfaces.sh`, `openspec validate --all`, `openspec validate --changes --strict`), `openspec validate ap-codemode --type spec --strict`, `openspec validate os-boundary-security --type spec --strict`, `just fast-check` (7/7 suites), and `just guard-no-python` (strictly docs/OpenSpec-only `.githooks/pre-push` Lane 1 gate).
  - Verified Phase 1 implementation PRs (`#1748`, `#1758`, `#1760`) landed cleanly on `origin/main` after local gates, cross-OS GitHub Actions CI, and `@codex review`.
- **Unchecked**:
  - Full local `just quality` (`test_cargo_cli_output.mjs` and `test_build_artifacts.mjs` in `scripts/static-checks.mjs` conflict locally with the host's `disk-hygiene` cargo shim rewriting fixture `CARGO_TARGET_DIR`; full repository CI runs in GitHub Actions on the archive PR).
  - Flagship-model live A/B comparison (`chatgpt-main` `invalid_grant`; `vertex-main` HTTP `404 Not Found` on this host).
  - Live Linux Landlock real-LLM A/B run (Linux Landlock worker confinement is verified in GitHub Actions Linux CI from `#1758`; this live A/B run exercised macOS Seatbelt).
- **Residual risk**: Low — this archive PR modifies only OpenSpec specification and archive Markdown under `openspec/`; Phase 2 (`add-codemode-proposals-and-intelligence`) and Phase 3 (`promote-codemode-methods`) remain explicitly parked pending their exit gates.

Operated runtime: `macOS arm64 (local Rust 1.101.0 freshly built alan binary d3a80b3bf, macOS Seatbelt sandbox-exec, isolated alan host serve + alan ns submit over live commandcode-main deepseek/deepseek-v4.1-flash, OpenSpec CLI 2.4.0, just openspec-check, just fast-check, just guard-no-python; local just quality blocked by host disk-hygiene cargo shim on build-artifact script fixtures; no live Linux Landlock LLM run and no flagship chatgpt-main/vertex-main run)`.
