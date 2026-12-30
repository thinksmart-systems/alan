# Read-Only `aP` Codemode and Host-Observed Dynamic Context Taint (Phase 1)

## Why

Alan already eliminated MCP schema prompt bloat through `mcp2fs` (`/mnt/mcp/<server>/`) and `/mnt/catalog` (`openspec/specs/mcp2fs-and-metrics-fileserver/spec.md`), retiring prompt-injected MCP tool registration. However, inspecting real local Alan rollouts reveals a distinct remaining bottleneck unique to `alan9`'s Plan 9 namespace model:

1. **Multi-turn `aP` virtual tree crawling**: Inspecting `/mnt/catalog`, `/mnt/branch`, `/mnt/package`, `/mnt/host-mount`, `/mnt/workstation`, `/mnt/connections`, `/mnt/route`, `/mnt/metrics`, and `/mnt/llm` currently forces sequential `list_dir` / `read_file` round-trips (observed up to 5–33 consecutive pure-read LLM turns in a single session) because native `bash` runs against Host filesystem paths and does not speak `aP` directly.
2. **Context flooding during multi-file filtering and aggregation**: Reading, joining, and reducing dozens of files through discrete `read_file` / `grep` / `list_dir` calls pushes raw intermediate bytes onto the Tape or triggers multi-turn retained-output pagination. Over half of historical `bash` calls are pure read-only search/filter pipelines rather than builds or tests, showing models already reach for scripts to avoid round-trip overhead whenever local shell access applies.

Introducing a **Phase 1 Read-Only `aP` Codemode** gives Agents a compact, sandboxed JavaScript execution tool over their Process's exact read-only `aP` namespace without breaking Alan's OS security boundary, HITE Yield recoverability, `EffectsIndex` idempotency, or V0 `context_tainted` egress gates.

### Three-Phase Codemode Roadmap

This proposal is **Phase 1** of a three-phase, evidence-gated progression:

1. **Phase 1 — `add-readonly-ap-codemode` (this change, ready to implement)**: Strictly read-only JavaScript execution over `aP` inside a zero-authority OS-confined QuickJS worker subprocess, backed by a Host `aP` broker and an unforgeable Host-observed Dynamic Taint Ledger.
2. **Phase 2 — `add-codemode-proposals-and-intelligence` (gated on Phase 1 rollout A/B evidence)**: Adds `Compute -> Propose` (`alan.propose`) so scripts emit validated side-effect proposals routed through Alan's existing `orchestrate_tool_batch_internal` / HITE Yield / `EffectsIndex` / `mcp2fs` lifecycle after taint flush, plus budgeted System 1 `alan.llm.decide` (`/mnt/llm/system1`) and strictly read-only `alan.mcp.callReadOnly`.
3. **Phase 3 — `promote-codemode-methods` (gated on Phase 2 and ADR-0077 milestones)**: Connects durable `codemode` action evidence to ADR-0077's `Definition` / `Binding` / `Evaluation` / `Example` / `Revision` return path so proven scripts can be frozen into offline regression examples, diffed without LLM calls, and explicitly promoted into reusable personal methods or Quartermaster `Package` commands.

## What Changes

- **Built-in `codemode` Tool (`crates/tools`, gated behind `codemode` feature)**:
  - Registers a read-only `codemode` tool (`ToolCapability::Read`, `presentation_is_read_only() -> false` so script runs stay standalone and auditable in TUI/GUI rather than collapsing into generic file-read groups).
  - Exposes a minimal async JavaScript API (`alan.ns.{cwd,stat,list,read,readJson,glob,grep}` and `alan.log`) with top-level `await`, `return`, and concurrent `Promise.all` over the Process's authorized read-only `aP` namespace.
- **Zero-Authority OS-Confined QuickJS Worker Subprocess (`quickjs-jit`, interpreter-only)**:
  - Uses Longbridge's MIT-licensed `quickjs-jit` (`rquickjs` over `quickjs-ng`, interpreter-only without the JIT compiler crate—requiring zero `com.apple.security.cs.allow-jit` macOS entitlement, zero Wasm/WASI toolchain, zero Python dependencies, and zero `unsafe` in Alan workspace crates).
  - Executes each invocation inside a dedicated, credential-free OS-confined worker subprocess (`Seatbelt` deny-default on macOS; `Landlock` zero-path + `NetworkPosture::Deny` on Linux) communicating with the Host broker solely over a framed `stdin`/`stdout` pipe. Fails closed when OS confinement is unavailable under confined trust postures.
  - Applies in-VM resource limits (`set_memory_limit`, `set_max_stack_size`, CPU-time `set_interrupt_handler`, prototype freezing) alongside Host-enforced wall-clock timeout, `CancellationToken` hard-kill, call-count/concurrency/read-byte ceilings, and `task_budget` admission.
- **Host-Owned `aP` Broker & Dynamic Taint Ledger (`crates/agent-engine`, `crates/tools`)**:
  - Reuses `NamespaceFs` over the Process's least-privilege `InProcessTransport` (`TOOL_READ_ONLY_SYSTEM_PREFIXES`, `FileKind::{Stream, Clone}` rejection, `HostMount` and workstream `allowed_mounts` enforcement).
  - Adds a non-spoofable Host-side `ToolExecutionObservations` side-channel on `ToolContext` consumed by `collect_ingested_taint_provenances` (`crates/agent-engine/src/runtime/tool_execution.rs`). Every canonical path opened, listed, read, or matched by the broker is fed into both `classify_untrusted_mount_path` and `async_workstreams.tainted_provenance_for_path` and persisted durably to `AgentMachine` **even when the script throws, times out, hits memory/call limits, or is cancelled**.
- **Structured Diagnostics, Output Redaction & Prompt Guidance**:
  - Emits stable `error_code` + `message` + actionable `remediation` for all sandbox, budget, syntax, and runtime failures.
  - Passes all script outputs (`value`, `logs`, `error`) through `adapter.project_text`, `redact_evidence_payload`, and `tool_payload_for_tape` (`evidence-retention-and-projection`), keeping Guest values strictly isolated from Host metadata keys.
  - Adds concise prompt guidance in `crates/agent-engine/prompts/runtime_base.md` so models use `codemode` for multi-tree `/mnt/*` exploration and multi-file aggregation while keeping simple single reads on `read_file`/`grep`.

## Capabilities

### New Capabilities

- `ap-codemode`: Defines the read-only `codemode` tool contract over `aP`, the zero-authority OS-confined QuickJS worker subprocess, narrowing-only resource/cancellation limits, structured error diagnostics, and unforgeable Host envelope boundaries.

### Modified Capabilities

- `os-boundary-security`: Extends coarse-grained `context_tainted` ingestion with Host-observed dynamic path tracking for script-driven namespace execution (fail-closed across errors, timeouts, and cancellations) and mandates fail-closed zero-authority OS confinement for embedded script worker subprocesses.

## Impact

- Affects `crates/agent-engine` (`ToolExecutionObservations` on `ToolContext`, taint collection in `runtime/tool_execution.rs`, `prompts/runtime_base.md`), `crates/tools` (`codemode` feature + worker/broker/protocol modules), `crates/os-host` (feature forwarding and worker launch wiring), `crates/alan` (hidden worker entrypoint `alan __codemode-worker` or companion binary + default feature wiring), and `scripts/check-embed-footprint.sh` (asserting `quickjs-jit` stays absent under `--no-default-features`).
- Preserves `scripts/rust-dependency-baseline.txt` with zero new inter-crate `alan-*` edges, preserves `unsafe_code = "deny"` across all workspace crates, passes `deny.toml` (`MIT`) and `just guard-no-python`, and requires no macOS Hardened Runtime JIT entitlement changes.
- Aligns with [ADR-0060](../../../docs/adr/0060-explicit-delegation-separates-approval-and-isolation.md), [ADR-0061](../../../docs/adr/0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md), [ADR-0068](../../../docs/adr/0068-personal-computing-and-composable-intelligence.md), [ADR-0073](../../../docs/adr/0073-workstation-host-root-agent-and-reverse-terminal.md), and [ADR-0077](../../../docs/adr/0077-self-hosting-personal-computing.md).
- Entry prerequisite for Phase 2 (`add-codemode-proposals-and-intelligence`) and Phase 3 (`promote-codemode-methods`).
