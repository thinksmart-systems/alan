# Consolidate to One Canonical `alan9` Instance per User/Channel

## Why

Today, bare `alan`, each project opened in `Alan.app`, and each external caller
using `alan mcp-serve` or `alan rpc` boots a separate `AlanOsHost`. When Codex
or Antigravity invokes `alan_start`, it spawns an isolated headless host that is
invisible in `Alan.app`, splitting human oversight, ADR-0071 Takeover/Hand-back,
and Workstream visibility across orphan processes. Consolidating to one
canonical `alan9` instance per user/channel (ADR-0072 M1) restores a single
control surface while preserving per-Process namespace, Host Mount Grant, and OS
sandbox isolation, and establishes the addressable host target required for M2
remote access.

## What Changes

- Define a canonical per-user/channel `alan9` instance bound to a well-known
  local `aP` Unix socket (`~/Library/Application Support/Alan/run/namespace.ap.sock`
  on macOS) with single-owner lock semantics.
- Keep Project and Workstream isolation strictly inside `alan9` via per-Process
  namespaces, explicit Host Mount Grants, OS sandbox confinement, and
  `AgentActorView::Client`—never introducing a machine-wide God Root or shared
  global chat history.
- Make bare `alan`, `alan mcp-serve`, and `alan rpc` **attach-first** clients of
  the canonical instance by default, binding or creating scoped Workstreams /
  Agent Processes inside that instance instead of spawning orphan headless
  hosts; retain explicit `--isolated` / `ALAN_INSTANCE_RUNTIME_DIR` for tests,
  CI, and deliberate scratch boots.
- Update `Alan.app` to host or attach to the canonical instance rather than
  spawning one `alan host serve` child per project, immediately surfacing
  externally delegated Workstreams with live ADR-0071 Takeover and Hand-back.

## Capabilities

### Modified Capabilities

- `alan-os-host-lifecycle`: Replace per-invocation host ownership with one
  canonical `alan9` instance per user/channel plus explicit `--isolated` opt-in.
- `external-control-plane`: Switch `alan mcp-serve` and `alan rpc` to
  attach-first targeting of the canonical instance with fail-closed remediation
  when no canonical host is running.
- `file-tree-native-alan-gui`: Host or attach to the canonical single instance
  from `Alan.app` and surface externally delegated Workstreams live.

## Impact

- Implements **M1** of [ADR-0072](../../../docs/adr/0072-single-instance-host-and-alan-anywhere.md).
- Affects `crates/os-host`, `crates/alan` (CLI, `mcp-serve`, `rpc`, `attach`),
  and `apps/alan-gui` (`host_runner.rs`, discovery, desktop store).
- Existing multi-instance integration tests must explicitly pass `--isolated` or
  a dedicated `ALAN_INSTANCE_RUNTIME_DIR`.
- Prerequisite for M2 (`add-iroh-remote-ap-access`) and M3
  (`add-alan-anywhere-ios-nsh`).
