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

### Phase 2 Entry Assessment (`add-codemode-proposals-and-intelligence`) — Superseded by §3

This initial 6-task calibration run proved confinement, least-privilege mounts, dynamic taint, and consistent `-35.7%` Tape-byte / `-18.3%` input-token gains, while identifying two gaps prior to unlocking Phase 2:
1. Sample size (`6` live tasks vs. `>= 10` required by `design.md`) plus single-model coverage.
2. Fast-tier exploratory multi-call habit (`T4`/`T5` issued 2 `codemode` calls instead of one single discovery + reduction script).

Both gaps are addressed in §3 below.

## 3. Expanded 10-Task Multi-Model Live-LLM A/B Exit Gate (`T1`–`T10`, Post-Prompt-Tightening)

### Prompt Tightening & Methodology

- **Prompt & tool-description tightening**: Tightened `CodemodeTool::description` (`crates/tools/src/codemode/mod.rs`) and `crates/agent-engine/prompts/runtime_base.md` (with unit tests in `crates/tools/src/codemode/mod.rs` and `crates/agent-engine/src/prompts/assembler.rs`) so multi-file and multi-tree tasks start directly with **one single `codemode` call** performing discovery (`list`/`glob`/`grep`), parallel reads (`Promise.all`), and exact JS filtering/aggregation/sorting (returning only the compact computed answer rather than dumping raw files or splitting across calls), preferring `glob`/`grep` under the 64-call cap while preserving flat 1-hop reads on discrete tools.
- **Binaries under test**: Freshly compiled worktree `alan` binaries carrying the exact tightened prompt (`strings`-verified for `"never dump raw file contents"`), with `codemode` registered in `turn_context.tools` on all 40 live trials and real macOS Seatbelt (`/usr/bin/sandbox-exec`) confinement active for `alan __codemode-worker`:
  - `deepseek/deepseek-v4.1-flash` (10 tasks / 20 trials): built on `38d6ab891` + prompt edits (`SHA-256: 7c588306e258459c686c95857f80b1ac35fab45460ee0f9daf03d616a03e3c23`).
  - `moonshotai/Kimi-K3.1-Pro` (10 tasks / 20 trials): built after rebasing the exact same prompt edits onto `origin/main` `0232ee42c` (`commit 4a5595a7e641`, `SHA-256: c9b872eb69d0d62f8485349a0c8aa48d10823081191ca5aac8162eba934647b3`), pinned to an isolated scratch binary path so concurrent `~/.local/bin/alan-dev` refreshes cannot swap binaries mid-run.
- **Cross-family live models & provider probe notes**:
  - **Fast tier**: `commandcode-main` (`openai_chat_completions_compatible`), model `deepseek/deepseek-v4.1-flash` (10 tasks, 20 trials).
  - **Cross-family Pro tier**: `commandcode-main`, model `moonshotai/Kimi-K3.1-Pro` (10 tasks, 20 trials).
  - **Other configured profiles (read-only verification)**: `chatgpt-main` live catalog verified (`alan-dev account models chatgpt-main` returned `gpt-6.3-astra` #1 after interactive login), `openrouter-main` (`338` live models, `$0.35` balance) and `opencode_go-main` (`40` live models) passed `alan-dev connection test`. `vertex-main` live catalog discovery succeeded (`source=live`, `18` models including `gemini-4-neon`, `gemini-4-argon`, `gemini-3.8-flash`) via regional `us-central1-aiplatform.googleapis.com/v1beta1/publishers/google/models`, whereas `alan connection test vertex-main` returned HTTP `404 Not Found` because `crates/alan/src/cli/connection/test_connectivity.rs:167` queries the global `/v1/projects/{project}/locations/global/publishers/google/models` path. Additionally, `crates/service-manager/src/agent_runtime.rs:619` enables `role_generation` unconditionally even when `ALAN_CONFIG_PATH` pins `connection_profile`, preventing isolated `alan host serve` from targeting non-default profiles (`chatgpt-main` / `vertex-main`) without mutating `System Store/connections/roles.toml`; both pre-existing host issues are logged for a separate focused fix PR rather than mutating user stores or widening this PR's scope.
- **Isolation & zero protected store mutation**: Every `(model, task, arm)` booted a fresh `alan host serve --isolated --no-resume-update --state-dir <tmp> --cwd <fixture>` with `ALAN_CONFIG_PATH` pinning `connection_profile = "commandcode-main"` (`allow_profile_switch = false`, in-memory `select-model` only) and submitted one turn via `alan ns submit --wait --json`. Verified zero mtime changes across `~/Library/Application Support/Alan/Host Store/**`, `System Store/connections/accounts/*`, and `System Store/connections/roles.toml` before and after both runs.
- **Arm fairness & symmetric accounting**: Identical task prompts, inline JSON schemas, and programmatically computed deterministic ground truths across both arms (`Arm A`: discrete read-only tools only, no `codemode`/`bash`; `Arm B`: neutral `Do NOT use bash` constraint). Symmetric Tape bytes sum exact UTF-8 serialized assistant `tool_requests` bytes plus exact untruncated `/agent/root/actions/<id>/output` bytes (excluding boot-time `cd` `a0`).

### 3.1 Fast Tier (`deepseek/deepseek-v4.1-flash`, `commandcode-main`, 10 tasks)

| Task | Category | Arm A Turns (Rounds) | Arm B Turns (Rounds) | Arm A Calls | Arm B Calls (`codemode`) | Arm A Tape Bytes (Req+Resp) | Arm B Tape Bytes (Req+Resp) | Tape Delta | Arm A Input / Peak Ctx Tok | Arm B Input / Peak Ctx Tok | Match (A / B) | Latency (A / B) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | ---: |
| `T1_mnt_catalog_and_trees` | Multi-/mnt/* (flat 1-hop) | 2 (1) | 2 (1) | 2 | 2 (0) | 5,554 B | 5,554 B | `+0.0%` | 23,367 / 12,764 | 23,311 / 12,736 | PASS / PASS | 15.2s / 9.3s |
| `T2_mnt_llm_drivers_audit` | Multi-/mnt/* (2-hop) | 3 (2) | 2 (1) | 11 | 1 (1) | 7,907 B | 4,153 B | `-47.5%` | 35,171 / 13,625 | 22,619 / 11,967 | PASS / PASS | 15.3s / 13.5s |
| `T3_man_and_catalog_cross_check` | /man + /mnt/* (3-hop) | 6 (5) | 9 (8) | 16 | 8 (6) | 23,184 B | 22,528 B | `-2.8%` | 88,817 / 19,869 | 143,286 / 22,533 | PASS / FAIL² | 40.9s / 106.1s |
| `T4_project_service_config_correlation` | Multi-file JSON (14 files) | 3 (2) | 2 (1) | 15 | 1 (1) | 11,466 B | 2,356 B | `-79.5%` | 37,191 / 15,474 | 22,095 / 11,438 | PASS / PASS | 20.8s / 10.5s |
| `T5_project_import_graph_audit` | Import graph (16 .rs + catalog) | 4 (3) | 2 (1) | 6 | 1 (1) | 10,576 B | 3,456 B | `-67.3%` | 50,664 / 15,326 | 22,585 / 11,952 | PASS / PASS | 34.0s / 12.6s |
| `T6_security_todo_and_catalog_join` | Cross-tree join (22 files) | 5 (4) | 3 (2) | 14 | 2 (2) | 8,695 B | 7,405 B | `-14.8%` | 61,717 / 14,427 | 35,473 / 13,230 | PASS / PASS | 25.6s / 19.5s |
| `T7_log_error_and_owner_rollup` | NDJSON log + owner rollup (26 files) | 5 (4) | 3 (2) | 28 | 2 (2) | 48,682 B | 7,600 B | `-84.4%` | 90,491 / 29,940 | 36,907 / 13,449 | PASS / PASS | 52.0s / 24.1s |
| `T8_package_advisory_waiver_audit` | Package/CVE/waiver join (19 files) | 3 (2) | 2 (1) | 21 | 1 (1) | 8,376 B | 1,956 B | `-76.6%` | 37,067 / 14,866 | 22,176 / 11,469 | PASS / PASS | 25.7s / 11.4s |
| `T9_release_gate_branch_rollout_join` | 3-hop branch/diff/source/rollout (24 files) | 7 (6) | 6 (5) | 39 | 23 (0) | 10,861 B | 10,788 B | `-0.7%` | 94,381 / 17,517 | 78,254 / 15,784 | PASS / PASS | 44.3s / 40.0s |
| `T10_man_mnt_policy_compliance_matrix` | 4-hop /man + /mnt + policies + .rs (26+ files) | 7 (6) | 4 (3) | 25 | 7 (2) | 20,591 B | 7,658 B | `-62.8%` | 99,031 / 19,415 | 48,882 / 13,827 | PASS / PASS | 49.7s / 29.1s |
| **Total (All 10 tasks)** | **10 tasks** | **45 (35)** | **35 (25)** | **177** | **48 (16)** | **155,892 B** | **73,454 B** | **`-52.9%`** | **617,897 / 173,223** | **455,588 / 138,385** | **10/10 vs 9/10** | **323.6s / 276.0s** |
| **Subset (`codemode` invoked)** | **8 multi-hop tasks** | **36 (28)** | **27 (19)** | **136** | **23 (16)** | **139,477 B** | **57,112 B** | **`-59.1%`** | **500,149 / 142,942** | **354,023 / 109,865** | **8/8 vs 7/8** | **264.1s / 226.7s** |

² On Flash `T3` Arm B, one exploratory `codemode` call hit `CODEMODE_CALL_LIMIT` (`64` `aP` calls) after an unscoped workspace traversal; the model recovered cleanly without crashing and got `pages_mentioning_agentfs` and `pages_mentioning_mount_paths` exact, but reported `total_man_pages: 75` instead of `6`.

### 3.2 Cross-Family Pro Tier (`moonshotai/Kimi-K3.1-Pro`, `commandcode-main`, 10 tasks)

| Task | Category | Arm A Turns (Rounds) | Arm B Turns (Rounds) | Arm A Calls | Arm B Calls (`codemode`) | Arm A Tape Bytes (Req+Resp) | Arm B Tape Bytes (Req+Resp) | Tape Delta | Arm A Input / Peak Ctx Tok | Arm B Input / Peak Ctx Tok | Match (A / B) | Latency (A / B) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | ---: |
| `T1_mnt_catalog_and_trees` | Multi-/mnt/* (flat 1-hop) | 2 (1) | 2 (1) | 2 | 2 (0) | 5,554 B | 5,554 B | `+0.0%` | 20,301 / 11,179 | 20,248 / 11,152 | PASS / PASS | 5.9s / 7.3s |
| `T2_mnt_llm_drivers_audit` | Multi-/mnt/* (2-hop) | 3 (2) | 1 (0) | 11 | 0 (0) | 7,907 B | 0 B | `-100.0%` | 30,391 / 11,776 | 9,152 / 9,152 | PASS / FAIL³ | 11.4s / 11.9s |
| `T3_man_and_catalog_cross_check` | /man + /mnt/* (3-hop) | 7 (6) | 3 (2) | 36 | 2 (1) | 58,671 B | 4,404 B | `-92.5%` | 127,029 / 29,352 | 31,819 / 11,977 | FAIL⁴ / PASS | 45.1s / 26.7s |
| `T4_project_service_config_correlation` | Multi-file JSON (14 files) | 4 (3) | 2 (1) | 16 | 1 (1) | 12,437 B | 1,585 B | `-87.3%` | 47,384 / 14,668 | 19,246 / 10,077 | PASS / PASS | 23.7s / 12.3s |
| `T5_project_import_graph_audit` | Import graph (16 .rs + catalog) | 3 (2) | 2 (1) | 18 | 1 (1) | 10,749 B | 3,294 B | `-69.4%` | 33,130 / 13,866 | 20,297 / 11,147 | PASS / PASS | 17.3s / 21.8s |
| `T6_security_todo_and_catalog_join` | Cross-tree join (22 files) | 3 (2) | 4 (3) | 12 | 5 (2) | 7,266 B | 9,396 B | `+29.3%` | 32,279 / 12,515 | 49,352 / 14,840 | PASS / PASS | 13.7s / 53.3s |
| `T7_log_error_and_owner_rollup` | NDJSON log + owner rollup (26 files) | 4 (3) | 2 (1) | 29 | 1 (1) | 63,280 B | 3,014 B | `-95.2%` | 75,073 / 30,155 | 19,863 / 10,677 | PASS / PASS | 37.5s / 13.1s |
| `T8_package_advisory_waiver_audit` | Package/CVE/waiver join (19 files) | 3 (2) | 2 (1) | 21 | 1 (1) | 8,955 B | 1,981 B | `-77.9%` | 33,079 / 13,661 | 19,922 / 10,700 | PASS / PASS | 22.6s / 23.4s |
| `T9_release_gate_branch_rollout_join` | 3-hop branch/diff/source/rollout (24 files) | 5 (4) | 3 (2) | 28 | 2 (2) | 9,157 B | 3,262 B | `-64.4%` | 56,760 / 14,600 | 31,532 / 11,554 | PASS / PASS | 37.7s / 21.0s |
| `T10_man_mnt_policy_compliance_matrix` | 4-hop /man + /mnt + policies + .rs (26+ files) | 4 (3) | 2 (1) | 24 | 1 (1) | 8,956 B | 2,734 B | `-69.5%` | 46,109 / 14,321 | 21,198 / 11,956 | PASS / PASS | 26.4s / 20.6s |
| **Total (All 10 tasks)** | **10 tasks** | **38 (28)** | **23 (13)** | **197** | **16 (10)** | **192,932 B** | **35,224 B** | **`-81.7%`** | **501,535 / 166,093** | **242,629 / 113,232** | **9/10 vs 9/10** | **241.4s / 211.5s** |
| **Subset (`codemode` invoked)** | **8 multi-hop tasks** | **33 (25)** | **20 (12)** | **184** | **14 (10)** | **179,471 B** | **29,670 B** | **`-83.5%`** | **450,843 / 143,138** | **213,229 / 92,928** | **7/8 vs 8/8** | **224.1s / 192.2s** |

³ On Kimi `T2` Arm B, the model answered directly in 1 turn with `0` tool calls (hallucinating driver names without calling `codemode` or discrete tools).
⁴ On Kimi `T3` Arm A, after 36 discrete calls across 6 rounds, the model miscounted `total_man_pages: 14` instead of `6`, whereas Arm B computed the exact ground truth via `codemode` in 2 rounds (`-92.5%` Tape bytes, `-40.6%` latency from raw `45,067 ms -> 26,749 ms`).

### 3.3 Prompt-Tightening Ablation & Combined 40-Trial Summary

- **Pre- vs. Post-Prompt-Tightening Ablation on `moonshotai/Kimi-K3.1-Pro` (exact same 10 tasks)**:
  - **Pre-tightening (`526dedc1f`, `SHA-256: f45321111446...`)**: Organic `codemode` selection on only `2/10` tasks (`2` calls); turns `-8.1%` (`37 -> 34`), tool rounds `-11.1%`, calls `-26.5%`, Tape bytes `-41.2%` (`169,525 B -> 99,642 B`), input tokens `-17.4%`, wall-clock latency `+3.8%`.
  - **Post-tightening (`4a5595a7e641`, `SHA-256: c9b872eb69d0...`)**: Organic `codemode` selection rose to **`8/10` tasks** (`T4`, `T5`, `T7`, `T8`, `T10` all completed in **1 single `codemode` call**; flat 1-hop `T1` stayed on 2 discrete calls); turns **`-39.5%`** (`38 -> 23`), tool rounds **`-53.6%`**, calls **`-91.9%`** (`197 -> 16`), Tape bytes **`-81.7%`** (`192,932 B -> 35,224 B`), durable rollout response bytes **`-91.6%`**, input tokens **`-51.6%`**, peak context tokens **`-31.8%`**, wall-clock latency **`-12.4%`**, with **`8/8` (`100%`) exact ground-truth accuracy** on all `codemode`-invoked tasks.
- **Combined Post-Prompt-Tightening Cross-Family Totals (20 task runs / 40 live trials: Flash + Kimi Pro)**:
  - **Constraint adherence**: `0 / 40` violations (`bash` never called; Arm A never called `codemode`).
  - **LLM turns**: `83 -> 58` (**`-30.1%`**); **tool-bearing rounds**: `63 -> 38` (**`-39.7%`**).
  - **Tool calls**: `374 -> 64` (**`-82.9%`**).
  - **Live Tape tool bytes (Request + Response)**: `348,824 B` (`31,461 B` req + `317,363 B` resp) -> `108,678 B` (`44,738 B` req + `63,940 B` resp), a **`-68.8%`** reduction (`-240,146 B`). Durable rollout response bytes dropped **`-75.0%`** (`223,367 B -> 55,891 B`).
  - **Tokens**: Reported input tokens `1,119,432 -> 698,217` (**`-37.6%`**); output tokens `37,868 -> 37,010` (`-2.3%`); sum of peak `context_tokens` `339,316 -> 251,617` (**`-25.8%`**).
  - **Wall-clock latency**: `564.9s -> 487.5s` (**`-13.7%` faster**; confined Seatbelt QuickJS worker runs took `49 ms–1,090 ms`).
  - **JS error & rescue rate**: `3 / 26` `codemode` calls returned structured errors (`11.5%`: `1` `CODEMODE_CALL_LIMIT` on Flash `T3`, `1` `CODEMODE_JS_RUNTIME_ERROR` on Kimi `T6`, `1` `CODEMODE_PATH_DENIED` on Kimi `T9`). Both Kimi errors (`2/2`) self-corrected on the next turn to exact `PASS`. Across the **16 `codemode`-invoked tasks** (`8` Flash + `8` Kimi), Arm B matched Arm A's exact accuracy (**`15/16` vs. `15/16`, `93.8%` parity, `0%` rescue-rate regression**) while cutting turns `-31.9%` (`69 -> 47`), rounds `-41.5%` (`53 -> 31`), calls `-88.4%` (`320 -> 37`), Tape bytes `-72.8%` (`318,948 B -> 86,782 B`), input tokens `-40.4%`, and wall-clock latency `-14.2%`.

### Phase 2 Entry Assessment (`add-codemode-proposals-and-intelligence`) — **EXIT GATE PASSED**

All three Phase 1 exit criteria in `design.md` are satisfied:
1. Automated security, dynamic taint, cancellation, DoS, and macOS Seatbelt / Linux Landlock confinement tests pass in CI (`#1748`, `#1758`, `#1760`).
2. Expanded `>= 10`-task cross-family live A/B evaluation (`T1`–`T10` x `2` models = `40` live trials) demonstrates large, consistent reductions in LLM turns (`-30.1%`), tool rounds (`-39.7%`), tool calls (`-82.9%`), live Tape bytes (`-68.8%`), input tokens (`-37.6%`), and wall-clock latency (`-13.7%`) with exact accuracy parity (`15/16` vs. `15/16`) on `codemode`-invoked tasks and zero constraint violations.
3. Zero regressions in `just fast-check`, `just openspec-check`, `just quality`, `just arch`, `just deny`, `just guard-no-python`, and `quickjs-jit` remains absent from `alan-os-host --no-default-features` (note: `./scripts/check-embed-footprint.sh` currently fails on pre-existing `tokio-tungstenite` in `crates/service-manager/Cargo.toml`, unrelated to `codemode`).

Phase 2 (`openspec/changes/add-codemode-proposals-and-intelligence`) is unlocked (`disposition.md` updated accordingly).

## 4. Verification Checks, Unchecked Items & Residual Risk

- **Checked**:
  - Unit tests for tightened `codemode` prompt and tool description (`cargo nextest run --locked -p alan -p alan-tools -p alan-agent-engine --features alan-tools/codemode -E '(package(alan-agent-engine) & test(prompts::assembler)) | (package(alan-tools) & test(description_guides))' --no-tests=fail`).
  - `cargo clippy --locked -p alan -p alan-tools -p alan-agent-engine --features alan-tools/codemode --all-targets -- -D warnings`.
  - `just fast-check` (7/7 suites), `just openspec-check` (`97` OpenSpec items / `26` active changes strict validation), `just arch`, `just guard-no-python`, `just deny`, and full `just quality` (`Repository quality gate passed.`).
  - `cargo tree --locked -p alan-os-host --no-default-features --edges normal` confirmed `quickjs-jit` remains absent from the minimal embed graph.
  - 40-trial (`T1`–`T10` x 2 arms x 2 cross-family models) live A/B eval on real macOS Seatbelt-confined `alan` binaries + 20-trial pre-tightening Kimi Pro ablation, with zero mutation to `Host Store/**`, `System Store/connections/accounts/*`, and `System Store/connections/roles.toml`.
- **Unchecked**:
  - Full `./scripts/check-embed-footprint.sh` green pass (pre-existing failure on `origin/main`: `alan-os-host --no-default-features` pulls `tokio-tungstenite` from `crates/service-manager/Cargo.toml` introduced in `#1536`; `quickjs-jit` itself is verified absent).
  - Live `chatgpt-main` (`gpt-6.3-astra`) and `vertex-main` (`gemini-4-neon`) A/B runs without mutating `roles.toml` (blocked on pre-existing `agent_runtime.rs:619` `role_generation` precedence over `ALAN_CONFIG_PATH` `connection_profile`; tracked as a separate small fix PR).
  - Live Linux Landlock real-LLM A/B run (Linux Landlock worker confinement is verified in GitHub Actions Linux CI; live A/B exercised macOS Seatbelt).
- **Residual risk**: Low — prompt/description tightening is covered by unit tests, validated empirically across 40 post-tightening live trials (plus 20 pre-tightening ablation trials), and introduces no new authority, dependencies, or runtime surface.

Operated runtime: `macOS arm64 (local Rust 1.101.0 freshly built alan binaries 7c588306e258 / c9b872eb69d0, macOS Seatbelt sandbox-exec, isolated alan host serve + alan ns submit over live commandcode-main deepseek/deepseek-v4.1-flash and moonshotai/Kimi-K3.1-Pro, OpenSpec CLI 2.4.0, just fast-check, just openspec-check, just arch, just guard-no-python, just deny, just quality, cargo clippy, cargo nextest; scripts/check-embed-footprint.sh blocked by pre-existing tokio-tungstenite on origin/main with quickjs-jit verified absent; no live Linux Landlock LLM run; chatgpt-main/vertex-main live A/B deferred pending separate agent_runtime.rs connection_profile fix)`.
