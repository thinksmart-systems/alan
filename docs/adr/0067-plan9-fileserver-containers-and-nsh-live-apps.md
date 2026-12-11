# Plan 9 File-Server Capabilities, MicroVM Execution Arenas, and `nsh` Live Apps

Status: proposed 2026-12-11 (planning and architectural direction; no runtime behavior is claimed shipped until its owning OpenSpec change lands, passes review, and syncs into canonical specs).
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

Three structural opportunities now align to elevate `alan9` into a complete, cross-platform Plan 9 for agent computing:

1. **Zero-bloat capability filesystems over MCP and telemetry**: Loading dozens of MCP tool schemas into every Agent Process bloats context windows and weakens least-privilege boundaries. Alan's existing `kind = "fileserver"` model (`/mnt/<service>`) already solves external capabilities cleanly; adding a universal `mcp2fs` bridge (`/mnt/mcp/<server>/`), live `/mnt/metrics` telemetry, and per-workstream mount allowlists brings zero-bloat discovery to the entire MCP ecosystem while allowing high-value integrations to graduate into native Rust `fileserver` packages.
2. **Hardware-isolated execution without breaking Plan 9 namespaces**: OS process sandboxes (Seatbelt, Landlock) share the host kernel and remain fragile against complex dependency builds or untrusted third-party agents. Modern lightweight microVM runtimes—Apple Containers (`apple/container` / `Virtualization.framework` on Apple Silicon macOS 26+) and Linux `libkrun` / rootless `crun`—provide sub-second 1-VM-per-workstream isolation with `VirtioFS` and `vsock`. Keeping `alan9 Kernel`, `Agent Execution Engine`, and `Connection Service` credentials on the trusted Host while running untrusted tool execution inside network-disabled, credential-free microVMs (`ExecutionArena`) preserves single-kernel namespace unity and prevents credential or rollout tampering.
3. **Agent-grown native apps on `nsh` + `nsh-ui-sdk`**: Chat transcripts and static Markdown tables remain a bottleneck for complex inspection (specs, workstreams, live metrics, diffs, data reviews). Because `nsh` (`0.9+`) compiles TSX directly to QuickJS bytecode (`.nshpkg`) with native rendering (AppKit / GTK / Win32 / GPUI / TUI), built-in TypeScript 7 checking (`nsh check`), headless UI testing (`nsh test`), and host embedding—and `nsh-ui-sdk` provides headless primitives plus the `nsh-agent/0.3` semantic bridge (`snapshot`, `query`, `act`, `observe`, HMAC `confirmToken`)—agents can author, verify, and launch capability-scoped native apps that project bi-directionally back into `alan9` at `/mnt/ui/<app>`.

## Decisions

### 1. Plan 9 `rio`-Style Alan Desktop (`Alan.app`) + Fusion Pop-Out, Preserving Core Iron Laws

This ADR explicitly amends [ADR-0064](0064-file-tree-native-alan-gui-direction.md)'s UI-layer restriction against window management: `Alan.app` evolves into a **Plan 9 `rio`-inspired native Agent OS desktop** supporting **two complementary presentation modes** over the exact same `aP` substrate:

- **Desktop OS Mode (`rio` Multi-Window Canvas — Primary)**: Opening a project space presents a calm, restrained native OS desktop rather than a chat-first sidebar app:
  - **Minimal OS Top Bar**: project/space switcher, `alan9` namespace status, active agent count, `Needs You` badge, live token/budget readout, `⌘K` launcher, and mode toggle.
  - **Multi-Window Desktop Canvas**: native windows for Root/Workstream sessions (`Chat | Tape | CoW Diff`), mounted `.nshpkg` apps (Plan/Workstreams, Live Metrics, agent-grown panels), and on-demand Namespace/Files inspectors—all supporting drag, resize, z-order focus, double-click maximize, right-click/shortcut launch, and one-click auto-tiling.
- **Fusion Mode (Host-Native Pop-Out)**: Any window on the Alan desktop can pop out into an independent macOS/Linux native OS window managed by the host window manager for lightweight side-by-side daily use.

Both modes strictly preserve Alan's core architectural iron laws:
- pure `aP` projection (`AgentActorView::Client`), zero private business database, zero side-channel RPC;
- zero ambient background `aland` daemon (per-project foreground `alan host serve` lifecycle);
- no embedded PTY terminal emulator (standard terminals remain symmetric `alan attach` peers).

### 2. Extend Existing `kind = "fileserver"` (`/mnt/<service>`) Rather Than Inventing `/dev`

Alan keeps `/mnt/<service>` and Quartermaster `kind = "fileserver"` as the single canonical external-capability abstraction (consistent with `github-fileserver` and `gdrive-fileserver`):

- **Universal `mcp2fs` bridge (`/mnt/mcp/<server>/`)**: mounts installed MCP servers as on-demand file trees (`tools/<name>/schema.json`, `call`, `status`, `events`) with zero startup prompt bloat; calls remain subject to Alan policy and HITE approval. High-frequency services progressively graduate into native Rust `fileserver` packages.
- **First-party telemetry & optional media FileServers**: expose live rollout/token/budget/SLO telemetry at `/mnt/metrics`, extend `crates/llm/src/gemini_catalog.rs` baseline discovery for current Vertex AI Gemini models, and allow an optional `media-fileserver` (`/mnt/media`) reusing existing Host-owned Vertex AI credentials for on-demand asset generation.
- **Per-workstream least-privilege mount allowlists**: Root explicitly declares which `/mnt/<service>` mounts a child workstream receives. Unmounted capabilities do not exist in the child's namespace.

### 3. Host-Trusted Control Plane + Per-Workstream MicroVM `ExecutionArena`

Alan strictly separates trusted control from untrusted execution:

- **Trusted Host Plane**: `alan9 Kernel`, `Service Manager`, `Agent Execution Engine`, Policy/Budget enforcement, Rollout/Checkpoint storage, `memfs`, `routefs`, and `Connection Service` credentials stay on the Host.
- **Untrusted Container Plane (`ExecutionArena`)**: Each write-capable or untrusted workstream (and any untrusted third-party agent binary) executes inside a dedicated, credential-free, network-disabled (`--network none`) microVM or rootless container:
  - **Workspace data plane**: Host OS Tier-3 CoW clone (`clonefile(2)` / `FICLONE`) mounted at `/workspace` via `VirtioFS` (or bind-mount on rootless OCI), plus a per-project persistent package-cache volume (`cargo`, `pnpm`, `pip`) to avoid cold dependency downloads.
  - **Namespace control plane (`aP over vsock` + Guest FUSE)**: Host projects a capability-scoped `aP` Unix socket into the container (`/run/alan/ap.sock`) via `apple/container --publish-socket` (over `vsock`) or Linux `AF_VSOCK` / bind-mount. A minimal static Linux helper (`alan-guest-mount`) mounts it via Linux Guest FUSE at `/mnt/*` and `/agent/self` inside the container—requiring zero macFUSE on macOS and keeping all OAuth/API credentials and outbound network traffic strictly inside Host-side `fileserver` processes.
- **Unified cross-platform `ArenaBackend` trait** (`crates/os-host`):
  - **Tier A (macOS 26+ Apple Silicon)**: `AppleContainerBackend` (`apple/container`, 1-VM-per-workstream, `VirtioFS`, `--publish-socket` over `vsock`).
  - **Tier A (Linux KVM)**: `LibkrunBackend` (`crun --krun` / `libkrun` wrapped in rootless userns, `VirtioFS`, `vsock`).
  - **Tier B (Linux without KVM)**: `RootlessOciBackend` (`crun` / `youki` + user/mount/pid/net namespaces + seccomp).
  - **Tier C (Zero-dependency fallback)**: Existing `HostNativeBackend` (macOS Seatbelt + NFSv3 reify / Linux Landlock).

### 4. Capability-Scoped `nsh` QuickJS `.nshpkg` Live Apps & `/mnt/ui/<app>` Bridge

Agent-grown native apps and starter workbench apps share one dogfooded runtime:

- **Build & verification gate**: Agents author TSX using `nsh` + `nsh-ui-sdk`, verify inside the sandbox with `nsh check` (TypeScript 7) and `nsh test` (headless UI engine), and compile to QuickJS bytecode (`.nshpkg`) via `nsh build`.
- **Capability-scoped host execution**: `Alan.app` loads `.nshpkg` packages inside a sandboxed QuickJS host with **zero ambient host filesystem or network access**; the app's sole data channel is a capability-scoped `aP` handle injected by `Alan.app`.
- **Bi-directional semantic collaboration (`/mnt/ui/<app>`)**: Apps built with `nsh-ui-sdk` automatically expose their `nsh-agent/0.3` semantic bridge (`snapshot`, `query`, `act`, `observe`, fail-closed HMAC `confirmToken`) as an `aP` `FileServer` mounted at `/mnt/ui/<app>`, allowing humans and agents to co-operate on live native UI.
- **Dogfooded starter apps**: Two flagship views—**Workstreams & Spec Tracker** and **Live Metrics & Budget Monitor**—ship as default-installed, uninstallable `.nshpkg` packages (TSX + `nsh-ui-sdk`) rather than hardcoded Rust panels, keeping core `Alan.app` lean and serving as golden reference templates for agent-generated apps.

## Phased Delivery Order

1. **Phase 0 (Prerequisite)**: Finalize and commit `polish-alan-gui-pro-workbench`, and upgrade `apps/alan-gui` from `nsh-core 0.8.0` to `0.9.0` to align with `nsh-ui-sdk v0.9.0` and the `nsh` CLI.
2. **Phase 1 (`add-mcp2fs-and-metrics-fileserver`)**: `mcp2fs` (`/mnt/mcp/*`), `/mnt/metrics`, per-workstream `fileserver` mount allowlists, and Vertex AI Gemini catalog / optional `/mnt/media` extension.
3. **Phase 2 (`add-container-execution-arena`)**: Unified `ArenaBackend` trait, `alan-guest-mount` (Linux Guest FUSE over `aP`), `AppleContainerBackend`, `LibkrunBackend` / `RootlessOciBackend`, Tier C fallback, and per-project dependency cache volumes.
4. **Phase 3 (`add-nsh-live-apps-runtime`)**: `Alan.app` Plan 9 `rio`-style Desktop OS UI (OS top bar + floating/tiled multi-window canvas + Fusion Pop-out), QuickJS `.nshpkg` sandbox host, `/mnt/ui/<app>` semantic bridge `FileServer`, `alan-live-app` skill, and the two dogfooded starter `.nshpkg` apps.

## Alternatives Considered

- **Running `Agent Execution Engine` and credentials inside the container**: Rejected; places policy enforcement, rollout evidence, and API keys inside the untrusted blast radius and breaks shared `alan-kernel` namespaces.
- **Introducing a new `/dev/*` namespace separate from `kind = "fileserver"`**: Rejected; duplicates Alan's already-shipped `github-fileserver` (`/mnt/github`) and `gdrive-fileserver` (`/mnt/gdrive`) contract.
- **Hardcoding Plan/Metrics views in Rust or using WebView/Electron for agent apps**: Rejected; Rust panels cannot be safely hot-grown by agents without a Rust toolchain, while WebViews sacrifice native UX and lack `nsh-ui-sdk`'s `nsh-agent/0.3` semantic bridge.

## Owning Changes

- [`add-mcp2fs-and-metrics-fileserver`](../../openspec/changes/add-mcp2fs-and-metrics-fileserver/proposal.md)
- [`add-container-execution-arena`](../../openspec/changes/add-container-execution-arena/proposal.md)
- [`add-nsh-live-apps-runtime`](../../openspec/changes/add-nsh-live-apps-runtime/proposal.md)
