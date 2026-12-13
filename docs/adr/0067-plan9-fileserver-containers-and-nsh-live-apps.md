# Plan 9 File-Server Capabilities, MicroVM Execution Arenas, and `nsh` Live Apps

Direction amended 2026-12-13 by [ADR-0068](0068-personal-computing-and-composable-intelligence.md).
OpenSpec tracks the remaining implementation and acceptance work.

Expands [ADR-0061](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md),
[ADR-0062](0062-project-workstreams-ledger-and-stateful-cron-streams.md), and
[ADR-0064](0064-file-tree-native-alan-gui-direction.md) while preserving
[ADR-0024](0024-plan9-kernel-model.md),
[ADR-0027](0027-north-star-capability-map.md),
[ADR-0045](0045-local-hosts-attach-over-ap-unix-sockets.md),
[ADR-0047](0047-closing-an-agent-view-only-detaches.md),
[ADR-0050](0050-host-mount-service-owns-host-file-grants.md),
[ADR-0051](0051-connection-service-owns-profiles-host-adapters-own-secrets.md),
[ADR-0054](0054-retire-desktop-client-prefer-terminal-hosts.md),
[ADR-0056](0056-bare-alan-attaches-to-root-agent.md),
[ADR-0060](0060-explicit-delegation-separates-approval-and-isolation.md),
[ADR-0063](0063-actor-fileserver-multi-writer-and-event-supervision.md), and
[ADR-0066](0066-file-native-external-control-plane.md).

## Context

Alan already ships a genuine Plan 9 substrate (`alan9`): per-process namespaces in `alan-kernel`, the `aP` protocol (`ActorFileServer`, `AgentActorView::Client`, `OpenMode::WriteExclusive`), `/proc`, `/agent`, `/srv`, `/mnt`, single-writer `memfs`, `routefs`, Tier-3 OS Copy-on-Write workspaces (`clonefile(2)` / `FICLONE`), Quartermaster `kind = "fileserver"` packages (`github-fileserver` at `/mnt/github` and `gdrive-fileserver` at `/mnt/gdrive` with Host-owned OAuth and domain allowlists), and a pure-`aP` `nsh` desktop workbench (`apps/alan-gui`).

The same services need to support terminal clients, scoped guest tools and
desktop views without multiplying authority. Discovery overhead, credential
exposure and the cost of adding a native view motivate these decisions.

## Decisions

### 1. One tiled desktop and optional Fusion

ADR-0064 permits presentation management. Use one continuous horizontal
surface with Acme-style tags, compact typography, a system bar for creation
and attention, a single Quick Open and an unlabelled spatial Dock. Open
Namespace on demand. Keep each Agent view focused on one destination.
Fusion can move a view to a host window without changing its aP session.

Keep the desktop a Client with disposable presentation state. No private
business store, ambient daemon, side channel or embedded PTY is required.
Closing a view leaves work in its owning Host. See ADR-0068 for Quit.

### 2. Extend `kind = "fileserver"` at `/mnt/<service>`

Alan keeps `/mnt/<service>` and Quartermaster `kind = "fileserver"` as the single canonical external-capability abstraction (consistent with `github-fileserver` and `gdrive-fileserver`):

- **Universal `mcp2fs` bridge (`/mnt/mcp/<server>/`)**: mounts explicitly enabled MCP servers as on-demand file trees (`tools/<name>/schema.json`, `call`, `status`, `events`) with zero startup prompt bloat; calls remain subject to Alan policy and HITE approval. Search, resources, Skills and command wrappers share the same scoped catalog. Preserve native domain services where useful.
- **First-party telemetry & optional media FileServers**: expose live rollout/token/budget/SLO telemetry at `/mnt/metrics`, extend `crates/llm/src/gemini_catalog.rs` baseline discovery for current Vertex AI Gemini models, and allow an optional `media-fileserver` (`/mnt/media`) reusing existing Host-owned Vertex AI credentials for on-demand asset generation.
- **Per-workstream least-privilege mount allowlists**: Root explicitly declares which `/mnt/<service>` mounts a child workstream receives. Unmounted capabilities do not exist in the child's namespace.

### 3. Host-Trusted Control Plane + Policy-selected `ExecutionArena`

Alan strictly separates trusted control from untrusted execution:

- **Trusted Host Plane**: `alan9 Kernel`, `Service Manager`, `Agent Execution Engine`, Policy/Budget enforcement, Rollout/Checkpoint storage, `memfs`, `routefs`, and `Connection Service` credentials stay on the Host.
- **Untrusted Container Plane (`ExecutionArena`)**: Require a dedicated microVM for untrusted builds and third-party agents. Allow rootless OCI for tasks permitting a shared kernel or native sandboxing for trusted operations. Verify the effective minimum, refuse unmet constraints and report actual enforcement. Keep guests credential-free and network-disabled.
  - **Workspace data plane**: Host OS Tier-3 CoW clone (`clonefile(2)` / `FICLONE`) mounted at `/workspace` via `VirtioFS` (or bind-mount on rootless OCI), with sanitized inputs, optional vetted read-only dependencies and private writable scratch. Keep workspace strategy, sandbox tier and service grants independent.
  - **Namespace control plane (`aP over vsock` + Guest FUSE)**: Host projects a capability-scoped `aP` Unix socket into the container (`/run/alan/ap.sock`) via `apple/container --publish-socket` (over `vsock`) or Linux `AF_VSOCK` / bind-mount. A minimal static Linux helper (`alan-guest-mount`) mounts it via Linux Guest FUSE at `/mnt/*` and `/agent/self` inside the container—requiring zero macFUSE on macOS and keeping all OAuth/API credentials and outbound network traffic strictly inside Host-side `fileserver` processes.
- **Unified cross-platform `ArenaBackend` trait** (`crates/os-host`):
  - **Tier A (macOS 26+ Apple Silicon)**: `AppleContainerBackend` (`apple/container`, 1-VM-per-workstream, `VirtioFS`, `--publish-socket` over `vsock`).
  - **Tier A (Linux KVM)**: `LibkrunBackend` (`crun --krun` / `libkrun` wrapped in rootless userns, `VirtioFS`, `vsock`).
  - **Tier B (Linux without KVM)**: `RootlessOciBackend` (`crun` / `youki` + user/mount/pid/net namespaces + seccomp).
  - **Tier C (Trusted native)**: Existing `HostNativeBackend` (macOS Seatbelt + NFSv3 reify / Linux Landlock).

### 4. Capability-Scoped `nsh` QuickJS `.nshpkg` Live Apps & `/mnt/ui/<app>` Bridge

An app can compose a service, command, Skill or optional view. Keep domain authority with its owner. Ephemeral views can be explicitly retained for a project or installed personally. Sharing is a separate decision.

- **Build & verification gate**: Agents author TSX using `nsh` + `nsh-ui-sdk`, verify inside the sandbox with `nsh check` (TypeScript 7) and `nsh test` (headless UI engine), and compile to QuickJS bytecode (`.nshpkg`) via `nsh build`.
- **Capability-scoped host execution**: `Alan.app` loads `.nshpkg` packages inside a sandboxed QuickJS host with **zero ambient host filesystem or network access**; the app's sole data channel is a capability-scoped `aP` handle injected by `Alan.app`.
- **Bi-directional semantic collaboration (`/mnt/ui/<app>`)**: Authorized apps built with `nsh-ui-sdk` can expose their `nsh-agent/0.3` semantic bridge (`snapshot`, `query`, `act`, `observe`, fail-closed HMAC `confirmToken`) as an `aP` `FileServer` mounted at `/mnt/ui/<app>`, allowing humans and agents to co-operate on live native UI.
- **Dogfooded starter apps**: Two flagship views—**Workstreams & Spec Tracker** and **Live Metrics & Budget Monitor**—ship as default-installed, uninstallable `.nshpkg` packages (TSX + `nsh-ui-sdk`) rather than hardcoded Rust panels, keeping core `Alan.app` lean and serving as golden reference templates for agent-generated apps.

## Delivery

Follow phases 6–8 of ADR-0068. Demonstrate scoped service discovery and
effect accounting, then verify isolation or refusal, then qualify the guest
runtime with both starter packages. Existing desktop tiles and Dock have
their own evidence. They do not establish Fusion or guest support.

## Alternatives Considered

- **Running `Agent Execution Engine` and credentials inside the container**: Rejected; places policy enforcement, rollout evidence, and API keys inside the untrusted blast radius and breaks shared `alan-kernel` namespaces.
- **Introducing a new `/dev/*` namespace separate from `kind = "fileserver"`**: Rejected; duplicates Alan's already-shipped `github-fileserver` (`/mnt/github`) and `gdrive-fileserver` (`/mnt/gdrive`) contract.
- **Hardcoding Plan/Metrics views in Rust or using WebView/Electron for agent apps**: Rejected; Rust panels cannot be safely hot-grown by agents without a Rust toolchain, while WebViews sacrifice native UX and lack `nsh-ui-sdk`'s `nsh-agent/0.3` semantic bridge.

## Owning Changes

- [`add-mcp2fs-and-metrics-fileserver`](../../openspec/changes/add-mcp2fs-and-metrics-fileserver/proposal.md)
- [`add-container-execution-arena`](../../openspec/changes/add-container-execution-arena/proposal.md)
- [`add-nsh-live-apps-runtime`](../../openspec/changes/add-nsh-live-apps-runtime/proposal.md)
