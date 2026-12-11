# Spec Delta

## Purpose

Defines Alan's cross-platform `ExecutionArena` isolation contract: Host-trusted control plane with
per-workstream credential-free microVM/container execution on macOS (`apple/container`) and Linux
(`libkrun`/`crun`), `VirtioFS` CoW workspaces, per-project cache volumes, and `aP over vsock` Guest
FUSE namespace projection.

## ADDED Requirements

### Requirement: Control plane and credentials stay on Host while tool execution runs in `ExecutionArena`
Alan SHALL keep `alan9 Kernel`, `Agent Execution Engine`, policy/budget enforcement, rollout
evidence, and `Connection Service` credentials on the Host, and SHALL execute write-capable
workstream tool commands inside an isolated, credential-free, network-disabled (`--network none`)
`ExecutionArena` when a Tier A or Tier B container backend is available.

#### Scenario: Arena process has zero credentials and no direct network egress
- **WHEN** a tool command runs inside a Tier A or Tier B `ExecutionArena`
- **THEN** no LLM API keys, OAuth tokens, or host `$HOME` directories exist inside the container
- **AND** direct outbound TCP/UDP connections fail because the arena defaults to `--network none`

### Requirement: Scoped `aP` namespace projects into the container via socket and Guest FUSE
`AlanOsHost` SHALL expose a per-workstream capability-scoped `aP` socket into `/run/alan/ap.sock`
(via `--publish-socket` / `vsock` on Apple Containers or `AF_VSOCK` / bind-mount on Linux), and
`alan-guest-mount` SHALL mount it via Linux Guest FUSE so containerized processes access allowed
`/mnt/*` services as ordinary POSIX files.

#### Scenario: Container process accesses Host-authenticated `fileserver` without holding secrets
- **WHEN** a containerized process reads `/mnt/metrics/summary.json` or `/mnt/github/...` granted in
  its workstream allowlist
- **THEN** the request traverses `Guest FUSE -> aP socket -> Host alan-kernel -> Host fileserver`
- **AND** all OAuth credentials and `network_domains` egress remain strictly on the Host

### Requirement: Workstream arena mounts CoW workspace and per-project dependency cache
Each `ExecutionArena` SHALL mount only the workstream's Tier-3 CoW workspace clone at `/workspace`
and an isolated per-project package-cache volume (`cargo`, `pnpm`, `pip`) at `/cache`, without
exposing the primary working tree or other projects' caches.

#### Scenario: Parallel builds reuse project cache without cross-project leakage
- **WHEN** two workstreams in the same project run builds inside separate microVMs
- **THEN** each writes only to its own CoW `/workspace` while sharing that project's `/cache` volume
- **AND** neither container can read another project's files or caches

### Requirement: Cross-platform `ArenaBackend` selects highest available tier with honest fallback
`crates/os-host` SHALL select `AppleContainerBackend` (macOS 26+ arm64), `LibkrunBackend` (Linux
KVM), `RootlessOciBackend` (Linux non-KVM), or `HostNativeBackend` (Seatbelt/Landlock fallback)
automatically and SHALL report the active `IsolationTier` truthfully in process status and GUI
Inspector surfaces.

#### Scenario: Missing `apple/container` falls back cleanly to Tier C
- **WHEN** `apple/container` is not installed on macOS
- **THEN** `AlanOsHost` falls back to `HostNativeBackend` (Seatbelt) without crashing
- **AND** process status and Inspector report `HostNativeFallback` rather than claiming microVM isolation
