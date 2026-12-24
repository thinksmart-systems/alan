# Workstation Host Personal Root, Two-Layer Secret Guard, JIT RO Leases, and Taint Gate (Phase A)

## Why

Alan's strict per-Process explicit mount baseline ([ADR-0035](../../../../docs/adr/0035-host-files-enter-only-through-explicit-host-mounts.md),
[ADR-0050](../../../../docs/adr/0050-host-mount-service-owns-host-file-grants.md))
protects host files, but coupling discoverability, read-only situational
awareness, and write/secret authority behind one pre-mount gate starves models
of context in daily engineering. `Personal` Root cannot inspect sibling
repositories or workstation docs, child Workstreams fail blindly on `ENOENT`
when reading sibling crates, and frustrated operators manually mount `$HOME`
without guarding secrets. At the same time, widening Root read visibility
requires closing the upward prompt-injection channel so untrusted external
content cannot drive silent data exfiltration.

## What Changes

- Establish the canonical `alan9` instance's **Workstation Read Root**: mount
  `$HOME` read-only at `/mnt/workstation` for `Personal` Root by default (with
  user configuration to narrow or disable the root), while keeping `Personal`
  Root writes limited to Personal Memory and scratch and delegating project
  mutations to Sandboxed Workstreams.
- Upgrade `HostDirPolicy` (`crates/hostfs`) and `SandboxSpec` into a
  Host-enforced **Two-Layer Secret Guard**:
  - **Layer 1 (Structural Exclusion)**: exclude `~/Library/` (entire subtree on
    macOS), CLI credential trees (`~/.ssh`, `~/.aws`, `~/.azure`, `~/.gnupg`,
    `~/.kube`, `~/.config/gh`, `~/.config/gcloud`, `~/.docker`,
    `~/.cargo/credentials*`, `~/.npmrc`, `~/.netrc`, `~/.pypirc`), and Alan's
    own stores (`.alan`, `.alan-dev`, `Host Store`, `System Store`)—hidden from
    `readdir`, denied on `walk`, and non-escalatable by Agents.
  - **Layer 2 (Filename-Pattern Redaction)**: keep secret-named files (`.env`,
    `.env.*` excluding `.env.example`/`.env.sample`/`.env.template`, `*.pem`,
    `*.key`, `*.p12`, `*credentials*.json`) visible in `readdir`, but reject
    `open`/`read` with a structured `secret-redacted` error; permit access only
    via explicit single-use human confirmation for one file without persistence.
- Publish a read-only **`/mnt/catalog`** discovery tree indexing known
  Workstation repositories, services, mounted FileServers, and Workstream
  summaries using logical references (never raw Host OS paths).
- Extend `request_mount` (`agent-mount-escalation`) so any **user-initiated
  Workstream** (including Tier A MicroVM arenas) can receive a zero-prompt,
  lifecycle-bound **JIT Read-Only Lease** for a Secret-Guard-filtered subtree
  covered by `/mnt/workstation` (auditable and immediately revocable), while
  externally/event-triggered workers, all write requests, out-of-domain paths,
  and Layer 2 secret-redacted files still require explicit human Yield.
- Add a V0 coarse-grained **`context_tainted`** egress gate in
  `alan-agent-engine`: ingesting untrusted external content marks the context
  tainted for the remainder of that context lifecycle; internal workstation work
  continues freely, while high-impact external egress and reverse-terminal
  mutations require single-action human Yield confirmation (without clearing
  taint).

## Capabilities

### Modified Capabilities

- `host-directory-mounts`: Refine default visibility for the canonical
  Workstation `Personal` Root `/mnt/workstation` guarded read root, add the
  Two-Layer Secret Guard (`readdir` visibility vs `secret-redacted`), and add
  the `/mnt/catalog` logical discovery index.
- `agent-mount-escalation`: Support zero-prompt JIT Read-Only Leases via
  `request_mount` for user-initiated Workstreams against `/mnt/catalog` logical
  entries while keeping external-trigger workers, write escalations, and
  single-file Layer 2 overrides strictly human-gated.
- `os-boundary-security`: Add V0 coarse-grained `context_tainted` egress gating
  to prevent upward prompt injections from triggering unapproved external
  effects.

## Impact

- Implements **Phase A** of [ADR-0073](../../../../docs/adr/0073-workstation-host-personal-root-and-reverse-terminal.md).
- Entry dependency: builds on archived M1 (`2026-12-22-consolidate-single-instance-host`).
- Affects `crates/hostfs` (`HostDirPolicy`, `secret-redacted` status),
  `crates/service-manager` (`HostMountService`, `/mnt/catalog`, JIT RO Lease),
  `crates/os-host` (Workstation Read Root activation, macOS Seatbelt / Guest
  FUSE RO projection), `crates/agent-engine` (`SandboxSpec` Layer 1/2 policy,
  `request_mount`, `context_tainted` egress gate), and `crates/tui` /
  `apps/alan-gui` (RO lease visibility, revocation, and taint/redaction Yield
  cards).
- Prerequisite for Phase B (`add-local-vm-workstation-and-browser`) and Phase C
  (`add-reverse-terminal-companion`).
