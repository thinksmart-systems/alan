# Design: Deterministic `command` Mode for `alan workflow`

## Threat Model & Trust Boundary

A deterministic `command` workflow spawns a host executable directly outside Alan's OS sandbox rather than entering an OS-confined `alan -p --ephemeral` turn.

- **Threat 1 — Silent privilege downgrade or confused deputy**: A manifest or conversational draft could omit trust posture or disguise an unconfined command as a governed workflow.
  - **Control**: `WorkflowManifest::validate()` fails closed unless `trust == WorkflowTrustPosture::HostAccountTrusted`. `alan workflow draft` remains strictly prompt-only and never synthesizes `command` or `host_account_trusted` manifests.
- **Threat 2 — Shell injection or ambiguous PATH resolution**: Invoking `/bin/sh -c` or a bare command name depends on ambient `PATH` and enables shell metacharacter expansion.
  - **Control**: `WorkflowCommandSpec` accepts direct argv only (`program` + `args`). `program` must be a non-empty absolute path (`Path::is_absolute()`) with no `..` parent traversal, no NUL/control characters, and bounded length (`<= 4,096` bytes). `args` are bounded in count (`<= 128`), per-arg bytes (`<= 8 KiB`), and total bytes (`<= 32 KiB`), with zero NUL characters. Execution spawns `tokio::process::Command::new(&program).args(&args)` directly with `Stdio::null()` stdin.
- **Threat 3 — Misleading silently ignored prompt/confinement config**: Allowing `mounts`, `packages`, `fileservers`, `model_profile`, `cron_stream`, `trigger_allowlist`, or `release_gate` on a `command` manifest would create an illusion of confinement or LLM routing that does not apply.
  - **Control**: `WorkflowManifest::validate()` rejects any of those fields alongside `command`, and enforces strict XOR between non-empty `prompt` and `command: Some(...)`.
- **Threat 4 — Runaway subprocesses or secret leakage into durable logs**: A timed-out or failing script could leak credentials to stdout/stderr or leave orphaned child processes running.
  - **Control**: `runner.rs` spawns the child in its own Unix process group (`process_group(0)`) with `kill_on_drop(true)`, enforces `effective_timeout_secs()` (exit `124`) and cooperative cancellation (`130`) via `kill(-pgid, SIGKILL)`, caps captured stdout/stderr to `2 MiB`, scrubs secrets via `scrub_and_bound_text()`, and persists bounded `runs.ndjson` entries (`usage: None`, `tool_calls: 0`, `ephemeral: false`) plus optional Project `inbox/` digests.

## Architecture & ADR-0070 Alignment

- **Zero ambient daemon, single scheduler owner**: `alan workflow render-schedule --target launchd|cron` continues emitting native OS scheduler entries targeting `<alan_bin> workflow run <id>`.
- **Zero LLM spend on deterministic checks**: `execute_workflow_run` dispatches `command` workflows directly without spawning `alan -p`, reading model config, or calling any LLM provider.
- **Schema backward compatibility**: `WorkflowManifest` keeps `schema_version = 1`; `prompt` uses `#[serde(default, skip_serializing_if = "String::is_empty")]` and `command` uses `#[serde(default, skip_serializing_if = "Option::is_none")]`, so existing prompt-only TOML/JSON manifests deserialize unchanged.
- **Module layout (1,000-line cap)**: `crates/alan/src/cli/workflow/command.rs` owns `WorkflowCommandSpec`, validation, and summary formatting (consumed by `manifest.rs`, `workflow.rs`, and `runner.rs`), keeping every Rust source file under 1,000 lines.
