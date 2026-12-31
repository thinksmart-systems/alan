# Design: Read-Only `aP` Codemode and Host-Observed Dynamic Context Taint (Phase 1)

## Context

In `alan9`, capabilities are mounted as `aP` file trees (`/mnt/project`, `/mnt/catalog`, `/mnt/workstation`, `/mnt/branch`, `/mnt/package`, `/mnt/host-mount`, `/mnt/connections`, `/mnt/route`, `/mnt/metrics`, `/mnt/mem`, `/mnt/github`, `/mnt/gdrive`, `/mnt/mcp/*`, `/mnt/llm`). Today, an Agent inspecting or aggregating across these trees faces an awkward split:

- Built-in read tools (`read_file`, `list_dir`, `grep`, `glob`) speak `aP` safely via `NamespaceFs`, but each dependent step requires a full LLM round-trip and dumps intermediate data onto the Tape.
- `bash` runs in the Host/Guest OS filesystem rather than directly over `aP`, carries broad OS blast radius, relies on shell-text classifiers under `context_tainted`, and cannot cleanly traverse virtual `FileServer` trees.

Meanwhile, Alan's architecture enforces strict invariants that naive Programmatic Tool Calling (PTC) breaks:

1. **HITE Yield & Crash Recovery** (`crates/agent-engine/src/runtime/transition.rs`): Mutating or taint-gated tool calls can `PauseTurn` and survive Host restarts; in-memory JS call stacks cannot be durably resumed across restarts.
2. **Unknown Effect Idempotency** (`crates/agent-engine/src/agent_machine/effects.rs`, `crates/service-manager/src/mcpfs/invoke.rs`): Side-effecting calls require per-effect idempotency keys and `Outcome::Unknown` reservations; mid-loop crashes inside a script would strand partial effects.
3. **V0 Context Taint** (`crates/agent-engine/src/policy/taint.rs`, ADR-0073 §4): Static inspection of outer tool arguments cannot detect paths dynamically constructed inside JavaScript (`"/mnt/" + "github/..."`) or tainted data leaked via thrown errors.

Phase 1 therefore scopes `codemode` strictly to **read-only `aP` inspection and deterministic data reduction**, moving side effects to Phase 2 (`Compute -> Propose`) and script promotion to Phase 3 (ADR-0077).

## Goals / Non-Goals

**Goals:**
- Reduce multi-turn `aP` virtual tree exploration and multi-file read/filter/aggregate round-trips to a single bounded `codemode` turn.
- Isolate untrusted model-authored JavaScript execution in a zero-FS, zero-network, zero-credential OS-confined subprocess using MIT-licensed `quickjs-jit` (interpreter-only, shared engine lineage with `nsh`).
- Enforce Process least-privilege `aP` visibility and `FileKind::{Stream, Clone}` guards by routing every guest read through the Host-owned `NamespaceFs` broker.
- Eliminate dynamic taint-laundering bypasses via an unforgeable Host-side `ToolExecutionObservations` side-channel flushed fail-closed to `AgentMachine`.
- Preserve `unsafe_code = "deny"`, `deny.toml`, `just guard-no-python`, `scripts/rust-dependency-baseline.txt`, `scripts/check-embed-footprint.sh`, and existing macOS Hardened Runtime signing without `allow-jit`.

**Non-Goals (Phase 1):**
- No mutating file operations, shell execution, or side-effecting MCP calls inside `codemode` (deferred to Phase 2 `Compute -> Propose`).
- No System 1 `decide()` or read-only `mcp2fs` `call` dispatch inside `codemode` (deferred to Phase 2; reading `/mnt/mcp/<server>/tools/<name>/schema.json` works naturally as an ordinary read-only `aP` file and taints context fail-closed).
- No script persistence, personal method binding, or Quartermaster promotion workflow (deferred to Phase 3).
- No Wasmtime/Javy runtime or Python interpreter (`monty` / `python3`).
- No cross-invocation mutable heap state; every `codemode` call starts with a fresh QuickJS `AsyncRuntime`.

## Decisions

### 1. Execution Substrate: `quickjs-jit` (Interpreter-Only) in a Zero-Authority OS-Confined Worker Subprocess

- **Engine choice**: Use `quickjs-jit` (`rquickjs` over `quickjs-ng`, MIT) with `default-features = false, features = ["std", "futures"]`—explicitly excluding `quickjs-jit-runtime` (the JIT compiler crate). Prebuilt bindings cover macOS (`aarch64`/`x86_64`) and Linux (`aarch64`/`x86_64`), requiring only `cc` at build time and zero `unsafe` in Alan crates.
- **Why OS-confined subprocess instead of in-process QuickJS or Wasmtime**:
  - Keeping QuickJS-NG's C parser/GC out of the main `alan` process prevents a C memory-safety bug triggered by prompt-injected data from accessing Host credentials, `Connection Service` state, or sibling workstreams.
  - A dedicated subprocess gives OS kernel process isolation, crash containment, and guaranteed instant teardown (`child.kill()`) on wall-clock timeout or `CancellationToken`, even if C-level regex backtracking ignores cooperative interrupts.
  - Avoids ~15–25 MB `wasmtime` binary growth, avoids `com.apple.security.cs.allow-jit` on macOS Hardened Runtime binaries (`scripts/sign-notarize-macos.sh`), and avoids maintaining a separate `wasm32-wasip1` / `wasi-sdk` build pipeline.
- **OS confinement profile for the worker**:
  - **macOS (`sandbox-exec` / Seatbelt)**: `(version 1) (deny default)` permitting only process execution of the resolved worker executable, read-only system shared libraries / dyld cache, and inherited `stdin`/`stdout`/`stderr` pipes—explicitly denying all network (`(deny network*)`), all user directories (`$HOME`, `/Users`, `/Volumes`, `/tmp`), Keychain, and child process spawning (`(deny process-fork)` / `(deny process-exec)` beyond initial exec).
  - **Linux (Landlock + network deny)**: Zero filesystem read/write path grants beyond dynamic loader/binary startup (applied immediately at worker startup before QuickJS initializes, alongside `PR_SET_NO_NEW_PRIVS` and `NetworkPosture::Deny` / seccomp socket denial when available).
  - **Fail-closed confinement contract**: Under `Governed`, `ConfinedSmart`, and `ConfinedTrusted`, if OS confinement cannot be activated for the worker subprocess, `codemode` SHALL fail closed with `CODEMODE_SANDBOX_UNAVAILABLE` rather than running unconfined. Under explicit `HostAccountTrusted`, execution may proceed only with zero `ToolSecretResolver`, cleared environment variables (`env_clear()`), and the same read-only Host `aP` pipe.
- **In-VM hardening**:
  - Configure `AsyncRuntime::set_memory_limit` (default 32 MiB, hard ceiling 64 MiB), `set_max_stack_size` (default 1 MiB), and `set_interrupt_handler` checking CPU/wall deadline and cancellation.
  - Evaluate a startup hardening prelude (modeled on `nsh-js/src/sandbox.rs`) that removes `eval` / `Function` constructors from user scope after wrapping the script body and freezes shared built-in prototypes (`Object.prototype`, `Array.prototype`, `String.prototype`, etc.) with override-mistake-safe accessors.

### 2. Wire Protocol & Concurrent `Promise.all` Framing

The Host broker spawns the worker (`alan __codemode-worker`, or test-injected worker executable) with `env_clear()`, closed extraneous FDs, and framed JSON lines over `stdin`/`stdout` (with hard per-frame byte caps):

1. **Host -> Worker `Init` frame**: `{ code, cwd, limits: { memory_bytes, stack_bytes, cpu_ms, max_log_bytes, max_output_bytes } }`.
2. **Worker -> Host `NsRequest` frame** (multiplexed by monotonic `req_id`): `{ id, op: "stat"|"list"|"read"|"glob"|"grep", args }`. Because each `alan.ns.*` binding returns a JS `Promise` backed by a `oneshot::Receiver` keyed by `id`, `Promise.all([...])` naturally emits concurrent request frames.
3. **Host -> Worker `NsResponse` frame**: `{ id, ok: <value> }` or `{ id, error: { error_code, message } }`.
4. **Worker -> Host `Finished` frame**: `{ ok: true, value, logs, truncated }` or `{ ok: false, error_code, message, logs }`.

The Host broker runs an async Tokio loop using `tokio::select!` with:
- A concurrency semaphore (`max_concurrent_calls = 8`),
- Hard cumulative counters (`max_calls = 64`, `max_total_read_bytes = 16 MiB`, `max_per_file_bytes = 2 MiB`),
- Narrowing-only per-call argument overrides (`timeout_ms` clamped to `500..=30_000`, `max_output_bytes` clamped to `1024..=65_536`),
- `CancellationToken` and wall-clock deadline triggering immediate `child.kill()` + reap without holding any `tokio::sync::Mutex` across `.await`.

### 3. Minimal Guest JS API (`alan`)

The worker injects a single frozen global `alan` object and evaluates `async () => { <code> }`:

- `alan.ns.cwd(): string` — initial canonical `alan9` namespace path (validated via `resolve_namespace_path` against Process `namespace_cwd`).
- `alan.ns.stat(path: string): Promise<{ path, kind, size, writable, executable }>`
- `alan.ns.list(path?: string): Promise<Array<{ name, kind, size }>>`
- `alan.ns.read(path: string, opts?: { offset?: number; maxBytes?: number }): Promise<string>`
- `alan.ns.readJson(path: string, opts?: { maxBytes?: number }): Promise<unknown>` (JS wrapper over `read` + `JSON.parse`)
- `alan.ns.glob(pattern: string, opts?: { path?: string; includeHidden?: boolean; maxResults?: number }): Promise<string[]>`
- `alan.ns.grep(pattern: string, opts?: { path?: string; glob?: string; maxMatches?: number }): Promise<Array<{ path, line, text }>>`
- `alan.log(...args: unknown[]): void` — appends bounded formatted lines to the returned `logs` array.

No `fetch`, `fs`, `process`, `Buffer` host I/O, `setTimeout` unbounded timers, or mutating APIs exist in Phase 1.

### 4. Host-Owned Dynamic Taint Ledger (`ToolExecutionObservations`)

To prevent taint laundering across dynamic paths or error exits:

1. `ToolContext` gains an optional Host-owned `Arc<std::sync::Mutex<ToolExecutionObservations>>` slot (`read_paths: Vec<String>`). Guest scripts never receive or control this structure.
2. In the Host `aP` broker, **before returning any bytes, directory entries, glob paths, or grep matches to the worker**, the broker records:
   - Every canonical path successfully opened or listed via `stat`/`list`/`read`,
   - Every canonical matched file path returned by `glob` or `grep`.
   - Note: `ENOTFOUND` / `NoAccess` errors on unmounted paths do not falsely taint; once a file/directory is actually opened and read, its canonical path is recorded immediately—even if the script later throws, hits `CODEMODE_MEMORY_LIMIT`, times out, or is cancelled.
3. In `crates/agent-engine/src/runtime/tool_execution.rs`:
   - `collect_ingested_taint_provenances` accepts the Host-owned `ToolExecutionObservations` alongside existing tool arguments/payloads.
   - For `codemode`, taint collection runs **unconditionally** (bypassing the `!payload_success` short-circuit used by single-path `read_file`/`list_dir` tools) and runs every observed path through both `classify_untrusted_mount_path` and `async_workstreams.tainted_provenance_for_path`.
   - `AgentMachine::mark_context_tainted_durable` persists any discovered provenance before the turn continues.

### 5. Unforgeable Envelope, Redaction, Presentation, and Error Codes

- **Envelope separation**: The Host constructs the final tool JSON `{ success, value, logs, truncated, stats }` (or `{ success: false, error_code, message, remediation?, logs, stats }`). Guest values are strictly nested under `"value"` and can never overwrite top-level keys (`success`, `action_id`, `stats`, `error_code`).
- **Redaction & projection**: All strings in `value`, `logs`, and `message` pass through `adapter.project_text`, `redact_evidence_payload`, and `tool_payload_for_tape` (`evidence-retention-and-projection`).
- **Presentation**: `CodemodeTool::presentation_is_read_only()` returns `false` so script executions stay visible as standalone inspectable actions rather than merging into collapsed read-only file groups.
- **Stable `error_code` catalog** (emitted consistently and covered by lockstep contract tests):
  - `CODEMODE_INVALID_ARGS`
  - `CODEMODE_SANDBOX_UNAVAILABLE`
  - `CODEMODE_TIMEOUT`
  - `CODEMODE_CANCELLED`
  - `CODEMODE_MEMORY_LIMIT`
  - `CODEMODE_CALL_LIMIT`
  - `CODEMODE_READ_LIMIT`
  - `CODEMODE_JS_SYNTAX_ERROR`
  - `CODEMODE_JS_RUNTIME_ERROR`
  - `CODEMODE_WORKER_CRASHED`
  - `CODEMODE_PATH_DENIED`

### 6. Workspace Placement & Feature Gating

- Add opt-in feature `codemode` to `crates/tools/Cargo.toml` depending on `quickjs-jit = { version = "=0.15.3", default-features = false, features = ["std", "futures"] }`.
- Forward `codemode = ["alan-tools/codemode"]` in `crates/os-host/Cargo.toml` (excluded from `--no-default-features`) and enable it in `crates/alan/Cargo.toml`.
- Keep all modules under `crates/tools/src/codemode/` (`mod.rs`, `broker.rs`, `protocol.rs`, `worker.rs`, `sandbox.rs`, `limits.rs`) well under the 1,000-line file cap.
- Update `scripts/check-embed-footprint.sh` to assert `quickjs-jit` is absent from `alan-os-host --no-default-features`.
- Zero additions to `scripts/rust-dependency-baseline.txt`.

## Risks / Trade-Offs

- **Subprocess cold start (~5–15 ms per call)**: Negligible compared to eliminating 3–30 multi-second LLM round-trips; if future tight loops measure cold-start friction, Phase 3 can evaluate a confined reusable worker pool with per-call fresh `AsyncRuntime` isolation.
- **Linux Landlock availability on older kernels**: Older Linux kernels without Landlock v1+ will hit `CODEMODE_SANDBOX_UNAVAILABLE` fail-closed under confined postures rather than degrading silently; `remediation` guides the user clearly.
- **Model code-generation error rate**: Poorly written JS can waste a turn. Mitigation: keep the injected `alan.ns` API surface tiny and predictable, include clear TypeScript-style signatures in the tool description, return structured `CODEMODE_JS_SYNTAX_ERROR` / `CODEMODE_JS_RUNTIME_ERROR` diagnostics with line/column info, and keep `read_file`/`grep`/`list_dir` available for single-step calls.

## Phase 1 Exit Criteria (Gate to Phase 2)

Before opening implementation on Phase 2 (`add-codemode-proposals-and-intelligence`):
1. All automated security, taint, cancellation, DoS, and confinement tests pass on both macOS and Linux CI.
2. Live A/B benchmark across >=10 real multi-tree `/mnt/*` and multi-file exploration tasks demonstrates measurable reduction in LLM tool turns and Tape bytes without increasing rescue rate.
3. Zero regressions in `just quality`, `just arch`, `just deny`, `just guard-no-python`, `just openspec-check`, and `scripts/check-embed-footprint.sh`.
