# Workstation Host, Root Agent, and Reverse Terminal Companion

Accepted direction, 2026-12-23 (decisions Q1–Q9 confirmed). Amends
[ADR-0035](0035-host-files-enter-only-through-explicit-host-mounts.md),
[ADR-0050](0050-host-mount-service-owns-host-file-grants.md),
[ADR-0060](0060-explicit-delegation-separates-approval-and-isolation.md),
[ADR-0068](0068-personal-computing-and-composable-intelligence.md), and
[ADR-0072](0072-single-instance-host-and-alan-anywhere.md).
Delivery is tracked in OpenSpec. Phase A is implemented, synchronized into
canonical specs (`host-directory-mounts`, `agent-mount-escalation`,
`os-boundary-security`), and archived under
[Phase A](../../openspec/changes/archive/2026-12-24-add-workstation-personal-root/proposal.md).
Existing canonical contracts remain in force for Phases B and C until their
respective OpenSpec changes are implemented and synchronized.

## Problem

Alan's strict per-Process explicit mount baseline ([ADR-0035](0035-host-files-enter-only-through-explicit-host-mounts.md),
[ADR-0050](0050-host-mount-service-owns-host-file-grants.md)) protects host files,
but creates three structural friction and safety problems in daily personal computing:

1. **Namespace starvation degrades model capability**: Coupling discoverability,
   read-only situational awareness, and write/secret authority behind one coarse
   pre-mount gate leaves the Root Agent and child Workstreams blind to sibling
   repositories, shared docs, local toolchains, and active project ledgers.
   Models waste turns hitting `ENOENT`/`EPERM` walls and cannot even discover
   what to request. Worse, users who grow frustrated manually mount their entire
   `$HOME`, accidentally exposing `~/.ssh`, browser cookies, `.env` files, and
   host stores with no guardrails.
2. **Split between autonomous workstation and foreground desktop assistance**:
   A capable personal agent needs two distinct operating surfaces:
   - **Digital Employee Workstation (Mode B, primary priority)**: a persistent,
     always-available environment with broad workspace context, its own browser
     and desktop tools, and zero contention with the user's primary keyboard and
     mouse.
   - **Foreground Companion (Mode A)**: low-friction, human-present assistance
     directly on the user's primary Mac (inspecting the active screen/selection
     or operating a specific app with a visible overlay).
   Treating these as separate agents splits memory, context, and supervision.
3. **Upward prompt injection ("confused deputy") against an unconstrained Root Agent**:
   Making the Root Agent completely unsandboxed on the user's primary Mac while sandboxing
   subagents stops malicious build scripts and runaway worker loops, but does
   not stop indirect prompt injections returned inside subagent summaries, web
   pages, or external issues from steering an over-privileged Root Agent into
   exfiltrating private data or mutating the host (the Lethal Trifecta / Meta's
   Agents Rule of Two).

## Decisions

### 1. Unified `Workstation Host` Abstraction (Mode B Primary, Pluggable Placement)

Define one protocol-level concept—**Workstation Host**—for a user's canonical
`alan9` instance ([ADR-0072](0072-single-instance-host-and-alan-anywhere.md))
that exposes the Root Agent and its Sandboxed Workstreams over `aP`.
Each instance exposes its Root Agent at `/agent/root`. It coordinates the
instance’s child Agent Processes.
[`Personal`](../../CONTEXT.md#personal-computing-adr-0068-direction) names the default
environment when no project is selected. Selecting a project changes the
working context. The Host determines which mounts each Process can access.

Placement can change while the `aP` attachment and reverse-mount contract stays the same.

| Placement | Target Use Case | Isolation Outer Boundary |
| --- | --- | --- |
| **Local Host-Native Workstation** | Zero-overhead macOS native development (`Xcode`, Rust, `nsh` GUI) on a single Mac | HostFS/OS **Secret Guard** + Sandboxed Workstreams + Taint-Gated Egress |
| **Local Persistent VM Workstation** | Single-Mac out-of-the-box Mode B digital employee (dual-volume lightweight Linux VM in Phase B; optional `VZMacOSVirtualMachine` post-Phase-C) | Hardware virtualization (`Virtualization.framework` / `apple/container` or Linux KVM), snapshot/rollback, separate browser and desktop |
| **Dedicated / Remote Workstation** | 24/7 sovereign personal workstation (for example, a dedicated Mac Mini or home server reached over [ADR-0072](0072-single-instance-host-and-alan-anywhere.md) Iroh `aP`) | Physical machine isolation + native macOS desktop and full toolchain |

Single-machine users get an immediate path without buying second hardware, while
dedicated-hardware deployments work without changing any `aP` client, GUI, or
Workstream contract.

### 2. Three-Tier Authority and Isolation Model

Instead of applying one uniform mount posture to every Process, Alan separates
authority across three explicit tiers:

| Dimension | Layer 1: Root Agent | Layer 2: Sandboxed Workstreams (Subagents) | Layer 3: Reverse Terminal (`/mnt/term`, Mode A) |
| --- | --- | --- | --- |
| **Role** | Coordinates authorized work across projects, memory and scheduling | Coding, builds/tests, dependency installs, external research, parallel/unattended execution | Human-present, short-lived primary-Mac capabilities projected on demand |
| **Filesystem Read** | **Default Workstation read root at `/mnt/workstation`** (`$HOME` by default, narrowable or disableable in Host config) under the non-bypassable **Two-Layer Secret Guard** | **Strict explicit namespace mounts** (target project + **zero-prompt JIT Read-Only Leases** via `request_mount` for user-initiated Workstreams) | **Unmounted by default**; Tier 1 exposes only active selection/clipboard and on-demand screen capture |
| **Filesystem Write** | Personal Memory and scratch only; controlled repository mutations delegate to Workstreams | **Scoped CoW clone / granted workspace only**; changes promote to source only after review | Read-only in Tier 1; Tier 2 UI actuation requires per-app allowlist, TCC, and visible overlay |
| **Execution & Tools** | Lightweight orchestration + Host-brokered FileServers (`/mnt/browser`, `/mnt/ui/<app>`, `/mnt/desktop`, `/mnt/github`, `/mnt/mcp`); never runs untrusted repo builds directly | Trusted daily dev: **Tier C wide sandbox** (Seatbelt + CoW + curated dev-registry egress proxy); untrusted/overnight: **Tier A microVM** ([ADR-0067](0067-plan9-fileserver-containers-and-nsh-live-apps.md) `ExecutionArena`) | Two-tier projection (`/mnt/term/selection`, `/mnt/term/screen`, `/mnt/term/ui/<app>`); **never exports raw primary-Mac shell** |
| **Credentials** | Owned strictly by Host adapters/FileServers; never injected into model text or shell env | **Zero host credentials**; external APIs accessed only through delegated `aP` FileServers | Primary-Mac credentials never exported |
| **Lifetime** | Persistent with the Workstation Host (supports [ADR-0070](0070-proactive-personal-computing.md) standing intents) | Per-Workstream/task, parallelizable, independently revocable and reclaimable | **Ephemeral lease**: immediately revoked on toggle-off, screen lock, 15-minute idle timeout, or Takeover |

#### Two-Layer Secret Guard (Enforced in `hostfs` / OS Confinement)

Broad read access for the Root Agent is strictly paired with non-bypassable read
exclusions enforced by `HostDirPolicy` and OS confinement (never delegated to
prompt compliance):

1. **Layer 1 — Structural exclusion (hidden and non-escalatable)**: On macOS
   Host-Native Workstations, exclude `~/Library/` in full (preventing ambient
   access to Keychains, browser cookie/login databases, Mail, Messages, Group
   Containers, and Alan's own `Host Store`), along with standard CLI credential
   trees (`~/.ssh`, `~/.aws`, `~/.azure`, `~/.gnupg`, `~/.kube`, `~/.config/gh`,
   `~/.config/gcloud`, `~/.docker`, `~/.cargo/credentials*`, `~/.npmrc`,
   `~/.netrc`, `~/.pypirc`) and Alan stores (`.alan`, `.alan-dev`). Layer 1
   paths are omitted from `readdir`, denied on `walk`, and refused if an Agent
   requests escalation.
2. **Layer 2 — Filename-pattern content redaction (visible in listing, explicit single-use override)**:
   Keep secret-named files (`.env`, `.env.*` excluding `.env.example`/`.env.sample`/`.env.template`,
   `*.pem`, `*.key`, `*.p12`, `*credentials*.json`) visible in `readdir` so
   models do not hallucinate missing configuration, but refuse `open`/`read`
   with a structured `secret-redacted` status. Reading a specific Layer 2 file
   requires an explicit, single-use, non-persistent human Yield confirmation.

#### Discovery Catalog (`/mnt/catalog`) and Zero-Prompt JIT Read-Only Leases

To eliminate blind guessing for the Root Agent and Sandboxed Workstreams:

1. Expose a lightweight read-only **`/mnt/catalog`** index describing known
   Workstation repositories, enabled FileServers, installed services, and active
   Workstream summaries using logical references only (zero raw Host OS paths).
2. Reuse the existing `request_mount` control operation (`access: read_only`)
   referencing a logical `/mnt/catalog` or `/mnt/workstation` target. For any
   **user-initiated Workstream** (including Tier A MicroVM arenas), Host Mount
   Service automatically projects a Workstream-lifecycle-bound read-only lease
   (under Secret Guard, auditable and immediately revocable) without pausing for
   a human Yield. **Externally or event-triggered automated workers**, all
   **write requests**, out-of-domain paths, and Layer 2 overrides still require
   explicit human authorization.

### 3. Organic Mode A + Mode B Fusion via Plan 9 Reverse Terminal Mount (`/mnt/term`)

Following Plan 9's `cpu(1)` convention, Mode A (primary-Mac foreground
companion) is not a second Agent runtime—it is a **reverse `aP` mount** exported
by the user's attached `Alan.app` into the Root Agent's namespace on the Workstation Host:

- When the user is away or working independently (**Mode B**), `/mnt/term` is
  not mounted. The Workstation Host cannot see or touch the user's primary Mac;
  the primary Mac and iPhone act strictly as renderers and human approval
  surfaces ([ADR-0071](0071-revocable-agent-delegation.md),
  [ADR-0072](0072-single-instance-host-and-alan-anywhere.md)).
- When the user activates companion mode at their primary Mac (**Mode A**),
  activation is **two-tier**:
  - **Tier 1 (one-click read-only)**: `/mnt/term/selection` (clipboard and
    active selection) and `/mnt/term/screen` (on-demand screenshot and window
    metadata).
  - **Tier 2 (per-app allowlist + TCC)**: `/mnt/term/ui/<app>` accompanied by a
    persistent click-through on-screen border/cursor overlay.
- Disabling companion mode, locking the screen, hitting the configurable idle
  timeout (default 15 minutes), or invoking the global Takeover hotkey
  immediately revokes all `/mnt/term` descriptors without disrupting background
  Workstation Workstreams.

### 4. Context-Taint Egress Gate (Closing the Upward Injection Channel)

To defeat upward prompt injection without adding everyday friction:

- **V0 (Day-1 baseline)**: Maintain a persisted coarse-grained `context_tainted`
  flag on Agent Machine continuity state. Ingesting untrusted external input
  (web pages, `/mnt/browser` snapshots, `/mnt/github` external issues/PRs,
  `/mnt/gdrive`, third-party MCP responses, or outputs from a tainted Subagent)
  sets `context_tainted = true` for the remainder of that context lifecycle.
- While tainted, internal workstation work proceeds freely (reading
  `/mnt/workstation`, writing Personal notes/scratch, dispatching Sandboxed
  Workstreams, drafting `Proposal`s), while **high-impact external egress**
  (sending external messages, publishing to remote services, non-allowlisted
  outbound transfers) and **mutating `/mnt/term`** pause for explicit
  single-action human Yield confirmation.
- Approving a single action executes that action only and does **not** clear
  `context_tainted`; taint clears only on a fresh clean context (`/new`) or
  explicit human reset. Finer-grained provenance tracking remains an iterative
  refinement.

### 5. Workstation Computer-Use Capabilities as Pluggable FileServers

Computer-use capabilities inside a Workstation Host follow Alan's existing
`kind = "fileserver"` boundary ([ADR-0067](0067-plan9-fileserver-containers-and-nsh-live-apps.md))
and ship incrementally without coupling core kernel development:

1. **`/mnt/browser`** (Phase B): Workstation-owned isolated persistent Chromium
   profile over CDP/aP with human window takeover for login/MFA/CAPTCHA/payment,
   plus an explicitly opt-in, per-tab/per-domain scoped primary-browser bridge
   (never reading `~/Library` cookie databases).
2. **`/mnt/ui/<app>`** (existing semantic bridge): Reuse `nsh-agent/0.3` for
   first-party and live `nsh` applications before general GUI scraping.
3. **`/mnt/desktop`** (Phase C): General Workstation GUI + Accessibility
   FileServer (preferring `nsh-agent/0.3` where present) with per-app
   allowlists, click-through visible overlay, sensitive-surface guards, and
   instant Takeover halt.

## Phased Delivery Map

Each phase is tracked 1:1 by its own OpenSpec change and verification evidence.
Local Apple Silicon `VZMacOSVirtualMachine` remains an optional post-Phase-C
placement backend behind the same `Workstation Host` contract and does not gate
Phase C exit.

| Phase | OpenSpec owner | Observable Exit Condition |
| --- | --- | --- |
| **Phase A** | [Workstation access](../../openspec/changes/archive/2026-12-24-add-workstation-personal-root/proposal.md) (archived; [verification](../../openspec/changes/archive/2026-12-24-add-workstation-personal-root/verification.md)) | On the canonical single-instance Host ([ADR-0072](0072-single-instance-host-and-alan-anywhere.md) M1), the Root Agent mounts `/mnt/workstation` read-only by default while Layer 1 (`~/Library/`, credentials) stays hidden/non-escalatable and Layer 2 (`.env`/`*.key`) fails closed as `secret-redacted`; user-initiated Workstreams (including Tier A MicroVM) obtain zero-prompt JIT RO Leases via `request_mount` while event-triggered workers and writes still yield; `context_tainted` blocks unapproved external egress across the tainted context lifecycle. |
| **Phase B** | [`add-local-vm-workstation-and-browser`](../../openspec/changes/add-local-vm-workstation-and-browser/proposal.md) | Single-Mac user boots, snapshots, and rolls back a dual-volume persistent Local VM Workstation (private persistent disk + optional host-side Secret-Guard-filtered RO host projection + reviewed promotion) and drives `/mnt/browser` (isolated persistent Chromium profile default + human takeover + opt-in scoped primary-browser bridge + taint-gated form submissions). |
| **Phase C** | [`add-reverse-terminal-companion`](../../openspec/changes/add-reverse-terminal-companion/proposal.md) | Primary Mac attaches to a remote dedicated Mac Workstation (over [ADR-0072](0072-single-instance-host-and-alan-anywhere.md) Iroh `aP`) or Local VM Workstation, activates two-tier `/mnt/term` companion projection with `/mnt/desktop` (`nsh-agent/0.3` preferred + Accessibility + click-through overlay), gates tainted `/mnt/term` mutations, and revokes all `/mnt/term` handles immediately on toggle-off, screen lock, 15-minute idle timeout, or Takeover. |

## Explicit Non-Goals

- **No unconstrained primary-Mac raw shell for the Root Agent**: High reach comes from
  guarded workstation read visibility, brokered FileServers, and optional
  dedicated Workstation isolation—never from exposing raw primary-Mac
  credentials or Alan's own `Host Store` to same-account shell execution.
- **No silent background access to the primary Mac**: `/mnt/term` is strictly
  human-present and opt-in; unattended Mode B work stays confined to the
  Workstation Host.
- **No unguarded `$HOME` mounts or raw cookie scraping**: Broad workstation
  reading is always paired with the Host-enforced Two-Layer Secret Guard, and
  optional primary-browser bridging never reads `~/Library` cookie databases.
- **No second protocol beside `aP`**: Workstation attachment, JIT RO Leases,
  computer-use capabilities, and reverse `/mnt/term` projection all use `aP`
  namespaces and descriptors.

## Consequences and Trade-Offs

- **Positive**: Eliminates namespace starvation and sibling-repo friction in
  daily engineering; preserves strict least privilege where execution risk
  actually lives (Sandboxed Workstreams and the user's primary Mac); unifies
  Mode B (digital employee workstation) and Mode A (foreground companion) under
  one Plan 9 mental model and one Root Agent.
- **Reconciliation with ADR-0035 / ADR-0050 / ADR-0068**: `Host Mount Service`
  remains the sole grant and projection owner. On the canonical Workstation Host,
  the Root Agent receives guarded read-only access at `/mnt/workstation` by
  default. Host configuration can narrow or disable it. Sandboxed Workstreams,
  writable mounts, `--isolated` and `--ephemeral` boots, and reverse `/mnt/term`
  projections retain their explicit grant requirements.
- **Denylist maintenance**: Any secret denylist requires continuous test
  coverage and conservative defaults (excluding all of `~/Library/` on macOS
  Host-Native Workstations mitigates most drift, and dedicated VM/hardware
  Workstations eliminate primary-Mac exposure altogether).
- **Single-Mac VM ergonomics**: Lightweight Linux VMs cover fast single-Mac
  Mode B onboarding well but cannot compile macOS/Xcode targets; supporting both
  Local Host-Native and Local VM placements behind one `Workstation Host`
  contract lets macOS developers stay fast while keeping Mode B accessible on a
  single laptop, with `VZMacOSVirtualMachine` available as an optional later
  placement.

## References

- [ADR-0028: Remote Attachment Model](0028-remote-attachment-model.md)
- [ADR-0035: Host Files Enter Only Through Explicit Host Mounts](0035-host-files-enter-only-through-explicit-host-mounts.md)
- [ADR-0050: Host Mount Service Owns Host File Grants](0050-host-mount-service-owns-host-file-grants.md)
- [ADR-0060: Explicit Delegation Separates Approval Posture from Execution Isolation](0060-explicit-delegation-separates-approval-and-isolation.md)
- [ADR-0061: Terminal-Native Alan, OS-Boundary Security, Quartermaster and First-Party Providers](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md)
- [ADR-0067: Plan 9 File-Server Capabilities, MicroVM Execution Arenas, and `nsh` Live Apps](0067-plan9-fileserver-containers-and-nsh-live-apps.md)
- [ADR-0068: Personal Computing and Composable Intelligence](0068-personal-computing-and-composable-intelligence.md)
- [ADR-0070: Proactive Personal Computing](0070-proactive-personal-computing.md)
- [ADR-0071: Revocable Agent Delegation and Human Control](0071-revocable-agent-delegation.md)
- [ADR-0072: Single-Instance `alan9` Host and Alan Anywhere](0072-single-instance-host-and-alan-anywhere.md)
