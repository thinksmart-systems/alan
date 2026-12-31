## ADDED Requirements

### Requirement: Scheduled workflows support deterministic host command execution without LLM turns

`WorkflowManifest` SHALL support a `command` mode (`program` and literal `args`) mutually exclusive with `prompt`. Validation SHALL fail closed unless `trust` is `host_account_trusted`, `program` is an absolute path without shell interpolation, and prompt-only fields are absent. `alan workflow run` SHALL spawn the executable directly with timeout, cancellation, secret-scrubbed logs, and optional project `inbox/` digests.

#### Scenario: Command workflow executes deterministically with zero LLM calls

- **WHEN** an operator registers a `command` workflow with `trust = "host_account_trusted"` and an absolute `program`, and invokes `alan workflow run <id>`
- **THEN** Alan spawns `program` directly with its literal `args` without spawning `alan -p` or making any LLM call
- **AND** Alan records a bounded, secret-scrubbed run entry (`usage: None`) in `runs.ndjson` and appends a project `inbox/` digest when `project_key` is set

#### Scenario: Command workflow without explicit host trust or with conflicting fields is rejected

- **WHEN** a manifest specifies `command` with non-`host_account_trusted` trust, a relative `program`, both `prompt` and `command`, or any prompt-only field (`model_profile`, `mounts`, `packages`, `fileservers`, `cron_stream`)
- **THEN** manifest validation and `alan workflow init` fail closed without persisting the workflow

#### Scenario: Conversational workflow drafting never creates host command workflows

- **WHEN** a user invokes `alan workflow draft` from natural language
- **THEN** Alan drafts only confined `prompt` workflows and never generates `command` or `host_account_trusted` manifests
