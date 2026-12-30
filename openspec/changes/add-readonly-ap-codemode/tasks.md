## 1. Host Observation Side-Channel & Dynamic Taint (`crates/agent-engine`)
- [ ] 1.1 Add Host-owned `ToolExecutionObservations` to `ToolContext` (`crates/agent-engine/src/tools/context.rs`) with write-only observation recording helpers and zero serialization into guest payloads.
- [ ] 1.2 Wire `ToolExecutionObservations` into `collect_ingested_taint_provenances` (`crates/agent-engine/src/runtime/tool_execution.rs`) so `codemode` persists taint fail-closed across success, JS error, timeout, memory limit, and cancellation for both untrusted external mounts and tainted async child paths.
- [ ] 1.3 Add unit and runtime integration tests covering dynamic path tainting, error/timeout fail-closed tainting, tainted child propagation, and clean local read non-tainting.

## 2. QuickJS Worker Subprocess & Zero-Authority OS Confinement (`crates/tools`, `crates/alan`)
- [ ] 2.1 Add opt-in `codemode` feature to `crates/tools/Cargo.toml` depending on `quickjs-jit = { version = "=0.15.3", default-features = false, features = ["std", "futures"] }` (interpreter-only, zero JIT crate, zero `unsafe`) and forward the feature in `crates/os-host` and `crates/alan`.
- [ ] 2.2 Implement framed `stdin`/`stdout` IPC protocol (`crates/tools/src/codemode/protocol.rs`) supporting multiplexed concurrent `Promise.all` requests, bounded frame sizes, and structured `error_code` responses.
- [ ] 2.3 Implement the QuickJS worker runtime (`crates/tools/src/codemode/worker.rs`) with `set_memory_limit`, `set_max_stack_size`, CPU/wall `set_interrupt_handler`, prototype-freezing hardening prelude, and frozen `alan.ns.*` + `alan.log` globals.
- [ ] 2.4 Implement zero-FS, zero-network OS confinement launch profiles (`crates/tools/src/codemode/sandbox.rs`: macOS Seatbelt deny-default and Linux Landlock zero-path + `PR_SET_NO_NEW_PRIVS` + network deny) with fail-closed `CODEMODE_SANDBOX_UNAVAILABLE` under confined postures, and wire hidden `alan __codemode-worker` entrypoint in `crates/alan`.
- [ ] 2.5 Add subprocess security and resilience tests: `while(true){}` -> `CODEMODE_TIMEOUT`, memory bomb -> `CODEMODE_MEMORY_LIMIT`, `CancellationToken` hard-kill without orphan processes, zero cross-call state, and direct OS FS/network syscall denial inside the confined worker.

## 3. Host `aP` Broker, `CodemodeTool`, Redaction & Prompt Wiring (`crates/tools`, `crates/agent-engine`, `scripts/`)
- [ ] 3.1 Implement the Host `aP` broker (`crates/tools/src/codemode/broker.rs`) reusing `NamespaceFs` over `InProcessTransport` with concurrency semaphore, call/read-byte ceilings, narrowing-only parameter clamping, `FileKind::{Stream, Clone}` rejection, and `ToolExecutionObservations` recording.
- [ ] 3.2 Implement `CodemodeTool` (`crates/tools/src/codemode/mod.rs`) with `ToolCapability::Read`, `presentation_is_read_only() -> false`, unforgeable Host envelope construction, `adapter.project_text`, `redact_evidence_payload`, and `tool_payload_for_tape` integration; register it in the builtin tool catalog when `codemode` is enabled.
- [ ] 3.3 Update `crates/agent-engine/prompts/runtime_base.md` with concise `codemode` guidance (multi-`/mnt/*` traversal and multi-file reduction vs single `read_file`/`grep`).
- [ ] 3.4 Update `scripts/check-embed-footprint.sh` to assert `quickjs-jit` stays absent from `alan-os-host --no-default-features`, and add lockstep tests covering every documented `error_code`.

## 4. Verification, A/B Evidence, PR Review & Archive Readiness
- [ ] 4.1 Run `just openspec-check`, `just fast-check`, `just arch`, `just deny`, `just guard-no-python`, `scripts/check-embed-footprint.sh`, `just quality`, and targeted macOS + Linux integration tests.
- [ ] 4.2 Run a bounded A/B evaluation against representative multi-`/mnt/*` and multi-file exploration tasks (recording turn counts, Tape bytes, and rescue rate) to establish Phase 2 entry evidence.
- [ ] 4.3 Open focused PR(s) (`<400 LOC` slices where practical) with explicit `Operated runtime:` evidence, pass CI and `@codex review`.
- [ ] 4.4 After merge, sync delta specs into `openspec/specs/ap-codemode/spec.md` and `openspec/specs/os-boundary-security/spec.md`, and archive under `openspec/changes/archive/YYYY-MM-DD-add-readonly-ap-codemode/`.
