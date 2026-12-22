# Design: Single-Instance `alan9` Host (M1)

## Context

Under ADR-0056, ADR-0064, and ADR-0066, every foreground `alan` command, every
project opened in `Alan.app`, and every `alan mcp-serve` / `alan rpc` call
created an independent `AlanOsHost`. That prevented an opaque background daemon
but caused external agents (Codex, Antigravity) to spin up invisible hosts
separate from `Alan.app`, forced `Alan.app` to juggle multiple `alan host serve`
child processes with colliding per-boot PIDs, and left Alan Anywhere without a
single canonical host endpoint.

[ADR-0072](../../../docs/adr/0072-single-instance-host-and-alan-anywhere.md)
resolves this by returning to one canonical `alan9` instance per user/channel
while keeping strict Plan 9 per-Process namespace and OS sandbox isolation.

## Goals / Non-Goals

**Goals:**
- One canonical live `alan9` instance per user/channel at a well-known local
  `aP` socket path.
- Zero-config visibility of Codex, Antigravity, and terminal runs inside
  `Alan.app`, including live ADR-0071 Takeover, Hand-back, and human-only Yield
  approvals.
- Full isolation between Projects and Workstreams inside the single kernel via
  per-Process namespaces, explicit Host Mount Grants, and OS confinement.
- Explicit `--isolated` (or unique `ALAN_INSTANCE_RUNTIME_DIR`) escape hatch for
  tests, CI, and scratch invocations.

**Non-Goals:**
- No machine-wide God Root or implicit cross-project mounts.
- No silent always-on background daemon that survives explicit Quit without
  user opt-in.
- No private control-plane database or non-`aP` side-channel RPC.

## Decisions

### 1. Canonical Local Endpoint & Single-Owner Lock
- Resolve the canonical runtime directory from the product Host Store root
  (e.g., `~/Library/Application Support/Alan/run/`), exposing
  `namespace.ap.sock` and a single-owner flock file (`host.lock`) plus minimal
  readiness metadata (`boot_id`, `owner_kind`, `pid`).
- Stale lock/socket files left by a crashed host are detected via non-blocking
  flock acquisition and cleaned up safely before booting a fresh canonical
  instance.

### 2. Per-Workstream Isolation Inside One `alan9` Kernel
- Each Project / Workstream spawned inside the canonical instance receives its
  own Process namespace, explicit Host Mount Grant projections, interaction
  working directory, and OS sandbox posture.
- Mounting a project grant into one Agent Process never exposes that grant to
  `/agent/root`, Personal, or sibling Workstreams.

### 3. Attach-First CLI and External Control Plane
- **Bare `alan`**: If the canonical socket is live and healthy, attach as a
  non-owning `AgentActorView::Client` (creating or attaching to a scoped Agent
  Process); if absent, boot the canonical foreground instance until exit unless
  `--isolated` is passed.
- **`alan mcp-serve` and `alan rpc`**: Default to attach-first against the
  canonical socket. Calling `alan_start` creates or binds a scoped Workstream /
  Agent Process inside the canonical instance and returns its `instance_id` /
  Process Reference (`boot_id` + `pid`) and `attach_cmd`.
- **Fail-closed when offline**: If no canonical instance is running, `alan_start`
  returns a structured error (`HOST_NOT_RUNNING` with clear remediation to start
  `Alan.app` or `alan host serve`) rather than silently spawning an orphan
  headless host. `--isolated` remains available for explicit CI/test runs.
- **Concurrent external agents**: Codex and Antigravity can attach
  simultaneously over `aP`, each bound to its own Workstream/Process under
  ADR-0071's single-delegate-per-Process rule.

### 4. `Alan.app` Single-Host Ownership
- On launch, `Alan.app` checks the canonical socket:
  - If no canonical host is running, `Alan.app` starts one canonical
    `alan host serve` child bound to the canonical runtime directory.
  - If a canonical host is already running (for example, started in a terminal
    or dedicated headless host), `Alan.app` attaches as a non-owning client.
- Opening multiple projects in `Alan.app` creates/resumes scoped Workstreams
  inside that single canonical instance instead of spawning additional
  `alan host serve` processes.
- Externally created Workstreams (from Codex / Antigravity / terminal) are
  discovered via `/proc` and `/agent` over `aP` and appear immediately in
  `Alan.app` with delegation indicators and Takeover / Hand-back controls.

## Risks / Trade-offs

- **Blast radius of a kernel panic**: Sharing one `alan9` process means an
  unhandled panic affects active Workstreams. Mitigation: enforce zero prod
  `.unwrap()`, keep domain execution in isolated child OS processes/sandboxes,
  and preserve rollout/checkpoint durability so restart recovers cleanly without
  replaying effects.
- **Test contention**: Parallel Cargo tests must never touch the user's
  canonical socket. Mitigation: test helpers default to `--isolated` /
  `tempfile` `ALAN_INSTANCE_RUNTIME_DIR`.

## Migration / Rollout

1. Land canonical endpoint resolution and single-owner lock in `crates/os-host`.
2. Switch `alan mcp-serve`, `alan rpc`, and bare `alan` to attach-first with
   `--isolated` opt-in; update integration tests to pass `--isolated`.
3. Simplify `apps/alan-gui` (`host_runner.rs` and desktop store) from N-host
   supervision to single canonical host ownership/attachment, reducing net LOC.
4. Verify Codex + Antigravity + `Alan.app` live co-supervision and ADR-0071
   Takeover/Hand-back on the single instance.
