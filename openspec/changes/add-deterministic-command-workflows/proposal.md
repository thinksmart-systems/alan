## Why

Deterministic recurring maintenance and evaluation drivers (such as daily exact-SHA Eval harnesses) do not need an LLM orchestration turn just to spawn a local script, yet still benefit from Alan's declarative `services/workflows` registry, bounded secret-scrubbed `runs.ndjson` logs, Project `inbox/` digests, and native `launchd`/`crontab` schedule rendering under ADR-0070 ("observe cheaply" and "no ambient daemon").

## What Changes

- Add a native deterministic `command` execution mode to `WorkflowManifest` (`schema_version = 1`, backward-compatible with existing `prompt`-only manifests) via `WorkflowCommandSpec { program, args }`.
- Enforce fail-closed manifest validation: strict XOR between `prompt` and `command`, mandatory explicit `trust = "host_account_trusted"`, absolute direct-argv `program` with no shell interpolation or NUL/control characters, bounded argument counts/sizes, and rejection of prompt-only fields (`model_profile`, `mounts`, `packages`, `fileservers`, `cron_stream`, `trigger_allowlist`, `release_gate`) on `command` workflows.
- Extend `alan workflow init` with `--command <PROGRAM>` and repeatable `--command-arg <ARG>`, update `alan workflow list` (plain text and JSON) to show workflow mode and target summary, and keep `alan workflow draft` strictly prompt-only.
- Execute `command` workflows directly in `alan workflow run` via `tokio::process::Command` with process-group reaping, timeout (`124`), cancellation (`130`), bounded output capture, secret scrubbing, `usage = None`, and Project `inbox/` digest emission—with zero `alan -p` spawn and zero LLM calls.

## Impact

- **CLI & manifest schema**: Backward-compatible extension to `crates/alan/src/cli/workflow/`; existing `prompt` manifests on disk continue loading and running unchanged.
- **Security boundary**: Deterministic host commands bypass Alan's OS sandbox and therefore fail closed unless `trust = "host_account_trusted"` is declared explicitly and `program` is an absolute direct-argv path; conversational `alan workflow draft` never emits `command` workflows.
- **Scheduling & observability**: Reuses existing `alan workflow render-schedule --target launchd|cron`, `logs`, and Project `inbox/` owners without introducing a second scheduler or ambient daemon (ADR-0070).
