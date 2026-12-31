# Recoverable Agent Tape verification

Local macOS arm64. Initial baseline d3a80b3bf3, updated through 557376084 to d071834d3. Use the worktree's binaries and
a temporary project and recorder directory. The service tests boot an
ephemeral Host and use the local file protocol with a scripted provider.
No paid model or user project is needed.

## Results

On d3a80b3bf3 plus the six local changes, 117 engine, 2 protocol,
26 service and 10 desktop tests passed. The service count includes the
9 Work catalog tests. A nested subprocess test is counted once. Clippy
passed with warnings denied for the three Rust workspace packages.
OpenSpec validation passed for the 100 items and 30 active changes.
All seven fast checks and five existing Quint models passed.

Both rebases preserved all six patches in git range-diff. At 254bc0d57
on d071834d3, all 155 targeted tests passed again, including the
Earlier and Later controls in the desktop harness. All seven fast checks
and OpenSpec validation of 99 items and 29 active changes passed again.

## Checks

| Boundary | Evidence |
| --- | --- |
| Recovery | Existing recovery suite, including Action identity, retention, unknown effects, grants and budget waits |
| Integrity | Agent Machine Tape tests cover normalized context, omitted records, truncation, restrictions and damaged ancestry |
| Independence | Seal C, advance to F, delete the source recorder, branch from C, restart and branch again from D′. Inspect both recorders for shared data and suffix exclusion |
| Dispatch | Work catalog tests exercise v1 Resume and result creation, v2 selection after advancement, duplicate request, wrong endpoint, untrusted Agent caller and unknown point. The scripted provider asserts the input prefix |
| Desktop | Work search and the delegation form exercise catalog selection and stale targets through the NSH test harness |

Reproduce the targeted runs from the repository root.

```sh
cargo test --locked -p alan-agent-engine -p alan-service-manager -p alan-agent-protocol --lib --no-fail-fast -- --test-threads 4 tape_point work_catalog recover new_agent project_workstreams fork_selection
cargo test --locked --manifest-path apps/alan-gui/Cargo.toml -p alan-gui --lib -- work::search desktop::delegation::resume tape_view
just fast-check
just openspec-check
just formal-check
```

Full crash injection, automatic reclamation, native Alan Dev acceptance,
live-model comparisons and load qualification remain open in tasks.md.
The five existing Quint models do not model the new disk protocol.

## Replaced paths and review scope

Startup no longer reopens and rebases the source for AgentFS Actions.
Path-based action restoration exists only in the test fixture. The desktop
removes the ambiguous Fork label from result quoting. Tape handoffs and
Quick Open both use the same selection and dispatch validation.

Rust source deltas against d071834d3 include tests.

| File | Added | Removed |
| --- | ---: | ---: |
| `apps/alan-gui/src/desktop/delegation/resume.rs` | 98 | 6 |
| `apps/alan-gui/src/palette.rs` | 4 | 1 |
| `apps/alan-gui/src/tape_view/handoffs.rs` | 21 | 11 |
| `apps/alan-gui/src/work/search.rs` | 89 | 30 |
| `crates/agent-engine/src/agent_machine.rs` | 1 | 0 |
| `crates/agent-engine/src/agent_machine/input_queue.rs` | 1 | 2 |
| `crates/agent-engine/src/agent_machine/recovery.rs` | 28 | 8 |
| `crates/agent-engine/src/agent_machine/tape_point.rs` | 35 | 0 |
| `crates/agent-engine/src/agent_machine/tape_point/tests.rs` | 137 | 0 |
| `crates/agent-engine/src/rollout.rs` | 13 | 2 |
| `crates/agent-engine/src/rollout/point.rs` | 289 | 0 |
| `crates/agent-engine/src/runtime/cron_streams.rs` | 1 | 1 |
| `crates/agent-engine/src/runtime/engine.rs` | 10 | 9 |
| `crates/agent-engine/src/runtime/engine_control_plane.rs` | 23 | 15 |
| `crates/agent-engine/src/runtime/engine_model_settlement_tests.rs` | 4 | 5 |
| `crates/agent-engine/src/runtime/memory_dream.rs` | 3 | 2 |
| `crates/agent-engine/src/runtime/memory_dream/sources.rs` | 1 | 1 |
| `crates/agent-engine/src/runtime/project_workstreams/checkpoint.rs` | 33 | 4 |
| `crates/agent-engine/src/runtime/project_workstreams/fork.rs` | 37 | 9 |
| `crates/agent-engine/src/runtime/project_workstreams/ledger.rs` | 5 | 1 |
| `crates/agent-engine/src/runtime/subagent_tool/batch.rs` | 4 | 1 |
| `crates/agent-engine/src/runtime/subagent_tool/workstream.rs` | 38 | 4 |
| `crates/agent-engine/src/runtime/transition/namespace_environment/agent_files.rs` | 32 | 46 |
| `crates/agent-engine/src/runtime/transition/namespace_environment/tests/agent_files.rs` | 30 | 0 |
| `crates/agent-engine/src/runtime/transition/new_agent.rs` | 25 | 6 |
| `crates/agent-engine/src/runtime/transition/turn_execution.rs` | 3 | 0 |
| `crates/agent-protocol/src/lib.rs` | 1 | 1 |
| `crates/agent-protocol/src/new_agent.rs` | 17 | 5 |
| `crates/service-manager/src/agent_runtime/history_discovery.rs` | 2 | 0 |
| `crates/service-manager/src/runtime/work_catalog.rs` | 18 | 5 |
| `crates/service-manager/src/runtime/work_catalog/continuation.rs` | 65 | 0 |
| `crates/service-manager/src/runtime/work_catalog/tests/dispatch.rs` | 13 | 0 |
