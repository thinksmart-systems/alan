# Personal computing and composable intelligence

Accepted direction, 2026-12-13. This decision amends ADRs 0055, 0062, 0064 and
0067. Delivery is tracked in OpenSpec. Existing canonical contracts remain
in force until their respective changes are implemented and synchronized.

## Problem

The desktop can attach to several boots with the same PID. A named Workstream
can outlive many such Processes. Selecting a project by directory, counting
only its focused Agent or taking a completed turn as delivery loses information
at exactly the point where the user needs to trust the system.

## Decisions

1. **One personal environment, bounded execution.** Start in Personal or
   restore the last environment. Personal can hold explicitly shared preferences,
   tools and knowledge. It has no implicit project mounts, summaries or credentials.
   ADR-0072 permits several projects on one Host. An explicitly independent
   Host remains an option for a separate lifetime or failure boundary.
   Each boot has its own ordinary Root. Users can ask Alan to coordinate work
   without choosing a Root or granting a supervisor machine-wide access.
2. **Views are disposable.** The desktop owns placement and attention. New
   creates an unbound view. The first explicit operation can resolve a file,
   open existing work or require execution. A view can follow a Process, but
   opening a second view never duplicates execution. Keep direct Agent creation
   available for deliberate independent work. Separate Host creation is advanced.
3. **Work can outlive execution.** Use the Ledger for named work, the live
   Process reference for execution and the authorized rollout/checkpoint for
   continuity. Let Root dispatch, resume or promote work. Store results with
   their domain owners. A receipt needs evidence for the actual target and
   completion criteria. Neither text in Tape nor a window reference is a recovery
   image. Preserve explicit effect identity across waits, retries and recovery.
4. **Compose through files.** Follow Plan 9's per-Process namespaces and
   [plumbing](https://9p.io/sys/doc/plumb.html) for resource handling. Discover
   handlers in scope, respect explicit choices and open resources through the
   owner's interface. Within one boot, Root coordinates Workstreams via routefs.
   Between boots, pass only authorized task material and evidence to independent
   owners. A reference carries no grant. Keep host-native grants and credentials
   behind Host adapters.
5. **Intelligence is callable.** Prefer deterministic resolution of explicit
   actions. Offer bounded typed evaluation (System 1) for relevant choices and
   deeper planning and generation (System 2) when warranted. These modes compose
   inside a Machine or an authorized application. Neither requires a new Process
   or a model call on every input. Keep effects in existing policy and service
   owners. Preserve explicit Shell input and the parked automatic command
   classifier. Any new work-routing evaluator needs independent qualification.
6. **Apps compose capabilities.** A view may consume another service, a
   FileServer may stand alone and a command or Skill may be useful without a
   view. Preserve a single authority for each domain. Installation, activation,
   execution and authorization stay separate.

## Consequences

A global chat history would mix unrelated authority and context. A permanent
coordinator would survive Quit and hide costs. Instead, tools can operate
directly over the visible trees even when evaluation is unavailable. Explicit
delegation may continue while the app runs with no visible windows. Quit ends
its managed work after confirmation and graceful shutdown. No detached worker
survives on the user's behalf. Independent terminal owners retain their Hosts.

### Who owns the work?

Consider a repair interrupted when a model provider becomes unavailable.
The user still needs to see the diff, find out which tests ran and decide
what another model may read. Open weights let the user run inference on
their own machine. Keeping control of the work also depends on where the
tools, project records and permissions live.

- **Model choice.** The [Connection Service](0065-file-native-provider-accounts-quotas-and-routing.md)
  owns model selection. The Agent Runtime Service uses the confirmed
  binding for new inputs. Hosted and local inference both fit behind this
  boundary. A model's ability to request a Tool gives it no right to use it.
- **Continuity.** The Project Ledger identifies the work. Files, rollouts
  and checkpoints tell us what happened. Memory can explain an earlier
  decision. Continuing with a different provider raises a separate question
  about which of those materials the user wants to disclose.
- **Control.** The user can judge a result against the affected files and
  [their own checks](../../openspec/specs/project-artifact-goals/spec.md).
  A replacement client still needs a valid attachment and
  [delegation](0071-revocable-agent-delegation.md) to act on a Process.

An external Agent client can bring its own model and run an
[authorized command](0066-file-native-external-control-plane.md#product-readiness-direction)
through alan9 to inspect a result without calling a second model inside
Alan. The [open-model pilot](../../openspec/changes/qualify-personal-daily-development/roadmap.md#open-model-pilot)
keeps that path separate from evaluating Alan as the primary Agent.

## Delivery map

[ADR-0077](0077-self-hosting-personal-computing.md) sets the longer-term
North Star. Its [roadmap](../../openspec/changes/archive/2026-12-31-qualify-alan-self-hosting/roadmap.md)
tracks how using Alan can lead to developing Alan. The readiness gates
and deferred work below still govern sequencing.

Phase numbers are stable identifiers. The order below governs implementation.
Each step requires evidence from its owners and clients before the next step.
Preserve the personal daily-use qualification gates.

| Phase | OpenSpec owner | Observable exit condition |
|---|---|---|
| 0 | Architecture alignment | Decision conflicts resolved and obligations assigned |
| 1 | [`add-file-tree-native-alan-gui`](../../openspec/specs/file-tree-native-alan-gui/spec.md), [`refine-alan-gui-workbench-ux`](../../openspec/specs/alan-gui-workbench-ux/spec.md), [`polish-alan-gui-pro-workbench`](../../openspec/specs/alan-gui-pro-workbench/spec.md), [`integrate-alan-gui-nsh-ui-sdk`](../../openspec/specs/alan-gui-nsh-ui-sdk/spec.md) | Correct targets, truthful evidence and safe exit across boots |
| 2 | [`connect-workstream-continuity`](../../openspec/changes/archive/2026-12-14-connect-workstream-continuity/verification.md) | Archived. Focus, Resume and result-based creation (legacy Fork) use project evidence. [Tape Fork](0078-recoverable-agent-tape-and-fork.md) has a separate recovery contract. A local delivery survived tile closure and manual reconciliation after restart without replay or stale approval. |
| GUI consolidation | [Workbench contract](../../openspec/specs/alan-gui-pro-workbench/spec.md), [verification](../../openspec/changes/archive/2026-12-14-consolidate-alan-gui-desktop/verification.md) | Archived. The Dock, Quick Open and on-demand Namespace own desktop navigation and browsing. The Rust size ratchet covers the standalone GUI. |
| 6 | [mcp2fs & metrics contract](../../openspec/specs/mcp2fs-and-metrics-fileserver/spec.md), [verification](../../openspec/changes/archive/2026-12-15-add-mcp2fs-and-metrics-fileserver/verification.md) | Archived. Scoped `mcp2fs` discovery and governed effects, read-only `/mnt/metrics`, per-workstream `allowed_mounts`, and Vertex AI baseline alignment landed across #1350–#1357. |
| 7 | [Execution arena contract](../../openspec/specs/container-execution-arena/spec.md), [verification](../../openspec/changes/archive/2026-12-16-add-container-execution-arena/verification.md) | Archived. Offline Workstream checks report verified Apple microVM, Linux KVM or explicit rootless OCI execution, or refuse launch. Promotion requires separate Host review. |
| Product Readiness & Daily-use Qualification | [Qualification](../../openspec/changes/qualify-personal-daily-development/roadmap.md), [delegation](0071-revocable-agent-delegation.md) | Verify independent Alan use, external clients, human control and the frozen real-work gates. |
| 8 (paused) | [`add-nsh-live-apps-runtime`](../../openspec/changes/add-nsh-live-apps-runtime/proposal.md) | Verify, run, inspect and promote a scoped app |

### Product readiness order

The same environment serves people using Alan as their primary Agent and
clients using its OS capabilities without an Alan model. Assess each path
separately. Keep a single desktop and no permanent mode choice.

0. Reconcile shipped contracts, capture a distinct baseline and begin bounded pilots.
1. [First run and distribution](../../openspec/changes/archive/2026-12-17-align-alan-first-run-and-distribution/verification.md)
   — delivered on 2026-12-17. Verified signed installation, upgrade, first
   task and project consent without relying on an external agent. The live
   run reused an existing connection. Fresh OAuth remains unverified.
2. [Direct commands and turn evidence](../../openspec/changes/archive/2026-12-17-verify-mcp-turn-evidence/verification.md)
   — delivered on 2026-12-17. Verified scoped project grants, command exits,
   paged output and queued results after timeout on the existing MCP tools.
3. [Scoped delegation and handoff](../../openspec/changes/archive/2026-12-21-scope-agent-delegation-and-handoff/verification.md)
   — delivered on 2026-12-21. Verified guidance, takeover, explicit queue
   decisions and hand-back against live Host evidence in Alan Dev. Client
   installation and browser authorization have separate acceptance gates.
4. `connect-external-agents` — verify Codex and Antigravity separately from
   registration to a task with independent evidence and safe disconnection.
5. Apply the [daily-use gates](../../openspec/changes/qualify-personal-daily-development/acceptance-matrix.md).
   Review the outcome before an explicit decision to resume Phase 8.

These are ordered slices. Open each proposed change at its turn. Keep pilots
out of the formal denominator and retain failed trials.

Use the existing Ledger, cooperative leases and domain receipts in Phase 2.
An unknown external result stops automatic replay. Reconcile against the owner
or leave it for explicit human resolution. No distributed transaction or
compensation framework is required.

Keep activity accounting, Context, Usage, explicit Finder mounts and keyboard
access independent of the removed sidebar, Activity home and Inspector Files.
The existing continuous desktop precedes Phase 8. Fusion and guest
execution have separate acceptance gates.

### Proactive personal computing

[ADR-0070](0070-proactive-personal-computing.md) sets the direction beyond
the current map. Offline replay of a known repair can inform design during
Phases 7–8. Production delivery follows the gates above and requires its own
OpenSpec approval. No deferred phase is reactivated by this decision.

### Single-instance host and Alan Anywhere

[ADR-0072](0072-single-instance-host-and-alan-anywhere.md) sets the direction
for consolidating local execution onto one canonical `alan9` instance per
user/channel (with attach-first external control) and delivering zero-account
remote `aP` access over Iroh and an `nsh` iOS companion (M1–M3). Each milestone
requires its own OpenSpec change and verification evidence.

### Workstation Host, Root Agent and reverse terminal companion

[ADR-0073](0073-workstation-host-root-agent-and-reverse-terminal.md) extends
[ADR-0072](0072-single-instance-host-and-alan-anywhere.md) with a unified
`Workstation Host` abstraction (local Host-native, local persistent VM, or
dedicated remote hardware), guarded read access for the Root Agent
under the Host-enforced Two-Layer Secret Guard, zero-prompt JIT read-only lease
derivation into Sandboxed Workstreams, V0 context-taint egress gating, and
Plan 9-style human-present reverse `/mnt/term` companion projection (Phases
A–C). Each phase requires its own OpenSpec change and verification evidence.

### Unified Quartermaster package model, desktop app and signed distribution

[ADR-0074](0074-unified-quartermaster-package-model-app-and-signed-distribution.md)
amends [ADR-0030](0030-quartermaster-package-management.md),
[ADR-0061](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md),
[ADR-0064](0064-file-tree-native-alan-gui-direction.md), and
[ADR-0067](0067-plan9-fileserver-containers-and-nsh-live-apps.md) to replace
mutually exclusive package kinds with one composable `Package` model
(`manuals`, `commands`, `services`, `llm_drivers`), make `mcp2fs` mandatory,
upgrade `/mnt/package` to a full Plan 9 `aP` tree, promote `Quartermaster` and
`Memory` into first-class Desktop Tiles outside `Settings`, and add signed
TUF/Git-backed remote Taps, `q.lock`, and upgrade Permission-Diff gates
(Phases 1A, 1B, and 2). Each phase requires its own OpenSpec change and
verification evidence.

### Deferred work

These proposals describe possible future scope. None is a prerequisite for
Phases 6–8. Existing scoped file access and explicit commands remain usable.

| Phase | OpenSpec owner | Decision |
|---|---|---|
| 3 | [`add-personal-environment`](../../openspec/changes/add-personal-environment/proposal.md) | Defer cross-boot descriptor exchange and federated namespaces. Allow only a lightweight startup preference on actual demand, with no implicit attachment or grant. |
| 4 | [`add-namespace-plumbing`](../../openspec/changes/add-namespace-plumbing/proposal.md) | Defer plumbing rules and handler routing. Reconsider only after three real Live Apps run in Phase 8 and demonstrate a shared need. |
| 5 | [`compose-intelligence-capabilities`](../../openspec/changes/compose-intelligence-capabilities/proposal.md) | Keep System 1 routing evaluation, corpus work and held-out thresholds parked. Existing explicit model use remains available. |

Apply the [architecture review rules](../../AGENTS.md#architecture-review-for-every-pr)
to each slice, including previously prototyped work. A third app must serve
a user need in its own right. The two planned starters do not qualify plumbing.

## Desktop navigation clarification (ADRs 0072, 0073 and 0078)

The desktop projects execution location, project binding, durable work and
process relationships independently. Filter windows by machine. Resolve a
new draft from the focused target and its placement. Keep project selection
on the draft. Count observed live processes in Monitor and discover saved
work from its catalog, including when no worker survives. Parentage describes
delegation. A Tape fork describes shared history at a recorded point.

Identify a process by boot and agent path. Inspect its mounts through procfs.
Reading a client tree, switching windows or attaching a peer conveys no new
resource authority. Importing a peer export, reverse exporting a leased tree
and activating an Owner Companion remain separate explicit operations.
