# alan-os-host-lifecycle Specification

## Purpose
Defines foreground invocation ownership of an alan9 instance, file-proven
readiness, per-invocation boot identity, and production composition.

## Requirements

### Requirement: Each foreground invocation owns its alan9 instance
Each host user/channel SHALL run at most one canonical `alan9` instance bound
to a well-known local `aP` runtime directory (`namespace.ap.sock` + single-owner
`host.lock`) unless `--isolated` or a custom `ALAN_INSTANCE_RUNTIME_DIR` is
specified. Projects and Workstreams SHALL remain isolated via per-Process
namespaces, explicit Host Mount Grants, and OS sandbox confinement with no
God Root or implicit cross-project mounts. Closing a non-owning client SHALL
only detach.

#### Scenario: Two terminal sessions start Alan
- **WHEN** two terminal sessions start `alan` for the same user without `--isolated` or a custom `ALAN_INSTANCE_RUNTIME_DIR`
- **THEN** the first session owns the canonical `alan9` instance and the second attaches to the canonical `namespace.ap.sock` under `AgentActorView::Client`
- **AND** exiting the non-owning attached session detaches without stopping the canonical instance

#### Scenario: Two invocations select the same runtime directory
- **WHEN** two invocations explicitly request host ownership of the same runtime directory
- **THEN** only one invocation acquires `host.lock` as owner
- **AND** the other either attaches as a non-owning client (for default attach-first flows) or fails to acquire ownership (for explicit host-boot flows)

#### Scenario: Terminal host retains a process
- **WHEN** a terminal host such as tmux detaches a view while retaining the Alan process
- **THEN** that process stays alive under its existing lifetime
- **AND** terminal-host identifiers grant neither Alan identity nor authority

#### Scenario: Two projects inside the canonical instance remain isolated
- **WHEN** two Workstreams for different projects run concurrently inside the canonical `alan9` instance
- **THEN** each Workstream receives only its explicitly granted Host Mounts and OS sandbox posture
- **AND** neither Workstream nor `/agent/root` gains implicit access to the other project's files or credentials

#### Scenario: Explicit isolated invocation boots an independent foreground host
- **WHEN** a caller starts `alan --isolated` or passes a unique `ALAN_INSTANCE_RUNTIME_DIR`
- **THEN** it boots an independent foreground `alan9` instance that does not contend for or attach to the canonical socket
- **AND** exiting that invocation shuts down only the isolated instance

### Requirement: Host readiness is file-proven
An invocation SHALL expose its renderer or explicitly addressed local attachments
only after the Standard Namespace, required services and `/agent/root` are
readable. Required failure SHALL fail startup, clean up the failed instance and
report an error rather than connect to an unrelated running instance.

#### Scenario: Root Agent fails to start
- **WHEN** `/agent/root` cannot be read during boot
- **THEN** the invocation reports startup failure
- **AND** it does not present a partial system or borrow another terminal's Root Agent

### Requirement: Host restart creates a new boot identity
Every host-owning boot (canonical or `--isolated`) SHALL create a fresh boot
identity, Process table, and Root Agent Process without deserializing live
Process state or replaying unknown effects. Non-owning attach-first clients
SHALL attach to the live canonical boot without creating a second boot
identity. Durable recovery SHALL require an explicitly selected record with
revalidated current authority and paused pending work.

#### Scenario: A Process reference belongs to another boot
- **WHEN** a client presents a reference with a different instance boot identity
- **THEN** Alan rejects it even if the PID has been reused

#### Scenario: A new invocation starts
- **WHEN** the user starts a new host-owning invocation without explicitly selecting recovery (or starts an attach-first client when the canonical instance is already live)
- **THEN** a fresh host boot creates a new boot identity without resuming a prior rollout, while an attach-first client binds to the existing live canonical instance under `AgentActorView::Client` without creating a second host

#### Scenario: User selects durable recovery
- **WHEN** the user explicitly selects valid durable execution evidence
- **THEN** it is interpreted by the existing recovery owners in a fresh instance or scoped Workstream
- **AND** reliable pending work is exposed paused with current access revalidated

#### Scenario: User selects missing or invalid recovery evidence
- **WHEN** the user explicitly selects a missing or invalid durable recovery record
- **THEN** recovery fails with a diagnostic rather than starting fresh execution

### Requirement: Product composition preserves production adapters
Mock providers and ephemeral test stores SHALL require explicit development/test
selection. Foreground product composition SHALL use the existing product adapters,
product stores and governance; running in-process SHALL NOT itself select a test
Host or weaken authorization.

#### Scenario: Product composition fails
- **WHEN** product composition fails to boot its independent foreground instance
- **THEN** startup fails with a diagnostic
- **AND** it does not substitute mock providers, test-only authority, or an
  ambient background Host

### Requirement: Foreground application exit ends its owned runtime
Actual Alan exit SHALL shut down its owned services and active execution through
the existing lifecycle and native descendant cancellation boundaries. Completed
effects SHALL remain completed. Forced termination or incomplete durable evidence
SHALL NOT be reported as successful cancellation or successful work. Terminal-host
view detach SHALL be distinguished from actual process exit.

#### Scenario: User exits Alan during work
- **WHEN** the user explicitly exits the foreground application
- **THEN** the instance stops admitting work and shuts down its owned execution
- **AND** it does not keep a detached Host running or roll back completed effects

#### Scenario: Native process is forcibly terminated
- **WHEN** Alan cannot complete orderly shutdown or persist a terminal outcome
- **THEN** later explicit recovery reports incomplete or unknown work from available evidence
- **AND** absence of completion does not authorize automatic replay

### Requirement: Ephemeral invocations leave the root rollout pointer untouched
An invocation started as ephemeral SHALL NOT read or overwrite the product root
rollout pointer and SHALL be rejected when combined with explicit recovery.

#### Scenario: An ephemeral invocation ends
- **WHEN** an ephemeral invocation runs and exits
- **THEN** the next explicit recovery selects the same durable work it would have before
- **AND** the ephemeral invocation never became the recorded root

### Requirement: Explicitly bound projects auto-load a read-only Project Ledger
When bare `alan` starts in an explicitly bound project directory, it SHALL load that project's read-only Project Ledger and unread workflow inbox summary without replaying effects or restoring revoked grants. Foreign checkouts SHALL NOT auto-bind by Git remote, and `alan --ephemeral` or `/new` SHALL bypass the Ledger.

#### Scenario: Bound project directory loads read-only Ledger on startup
- **WHEN** a user runs bare `alan` in an explicitly bound project directory
- **THEN** Root Agent loads the project's read-only Ledger and unread `inbox/` summary
- **AND** current Host Mount grants and `task_budget` limits are revalidated rather than inherited as live capabilities
- **AND** no previously completed side effect is replayed automatically

#### Scenario: Ephemeral invocation bypasses Project Ledger
- **WHEN** a user runs `alan --ephemeral` or executes `/new` inside a bound project directory
- **THEN** the session starts with clean Root context
- **AND** the bound project's `ledger.json` is neither loaded into prompt context nor overwritten

#### Scenario: Foreign checkout does not auto-bind by Git remote
- **WHEN** a user starts `alan` in a separate checkout or clone sharing a Git remote with an already bound project
- **THEN** Alan does not implicitly bind or load the first project's Ledger or summaries without explicit user binding

### Requirement: Foreground exit checkpoints active workstreams without spawning a background daemon
Actual exit of a host-owning `alan` process (canonical or `--isolated`) SHALL
quiesce active in-instance workstreams, flush durable checkpoints, and shut
down its owned children without launching an ambient replacement daemon. Exit
of a non-owning attached client (`alan`, `alan mcp-serve`, `alan rpc`, or
non-owning `Alan.app`) SHALL only detach and leave the canonical host running.

#### Scenario: Normal foreground exit flushes checkpoints and stops children
- **WHEN** the user exits a host-owning `alan` instance while workstreams are active or idle
- **THEN** Alan persists durable checkpoints for active `persistent` workstreams and stops all owned child Agent Processes
- **AND** no unrequested background Alan daemon continues running after host exit

#### Scenario: Terminal-host detach retains live foreground instance
- **WHEN** a terminal multiplexer such as tmux detaches a view while keeping the native host-owning `alan` process alive
- **THEN** active in-instance workstreams continue running under that host process without spawning a separate daemon

#### Scenario: Non-owning client exit detaches without stopping canonical workstreams
- **WHEN** a non-owning attached client (`alan`, `alan mcp-serve`, `alan rpc`, or non-owning `Alan.app`) exits while workstreams are running in the canonical instance
- **THEN** the client disconnects cleanly without stopping the canonical host or its active workstreams

### Requirement: Scheduled workflows support project inbox digests and guarded Stateful Cron Streams
Root SHALL draft scheduled `WorkflowManifest` definitions conversationally and install `launchd` or `crontab` triggers only after explicit confirmation. Stateless runs SHALL write redacted digests to project `inbox/`, while Stateful Cron Streams SHALL resume under a per-stream lease lock with compaction, budget caps, grant revalidation, and failure auto-pause.

#### Scenario: Conversational workflow creation requires explicit confirmation
- **WHEN** a user asks Root to create a recurring daily task
- **THEN** Root drafts the schedule, trust posture, grant scope, and budget cap for inspection
- **AND** `launchd` or `crontab` registration occurs only after explicit user confirmation

#### Scenario: Stateless scheduled workflow writes to project inbox
- **WHEN** a project-bound stateless `alan workflow` run finishes
- **THEN** it appends a bounded, secret-scrubbed digest entry to the project's `inbox/` directory in System Store

#### Scenario: Stateful Cron Stream enforces guardrails and lease lock
- **WHEN** a Stateful Cron Stream triggers on schedule
- **THEN** it acquires the per-stream lease lock, revalidates live grants and trust posture, applies compaction if over threshold, and enforces the per-run `task_budget` cap
- **AND** if consecutive failures reach `max_consecutive_failures`, it marks the stream `paused_error` and writes an alert entry to `inbox/`

#### Scenario: Stateful Cron Stream defers on interactive lock contention
- **WHEN** a Stateful Cron Stream triggers while an interactive `alan` session holds the target stream's lease lock
- **THEN** the scheduled run exits cleanly without mutating the checkpoint and records a contention notice in `inbox/`

### Requirement: Independent recovery binds one authorized project inside the canonical Host

The Host SHALL accept scoped continuation only for an explicit durable
source and a currently authorized, matching project. The Host SHALL prevent
duplicate admission of the same recovery request and SHALL keep the shared
Root and siblings unchanged.

#### Scenario: Selection races a grant or ownership change

- **WHEN** the source becomes active or the project binding no longer matches before admission
- **THEN** the Host declines continuation and releases provisional resources without admitting work

#### Scenario: A recovery reply disappears

- **WHEN** the client loses the response after a scoped Process was created
- **THEN** reconciliation identifies the original operation or reports an unconfirmed result
- **AND** reconnection does not open another Process or replay a turn
