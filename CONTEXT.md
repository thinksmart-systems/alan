# Alan Vocabulary

This glossary is descriptive. Normative behavior lives in OpenSpec; architectural
decisions live in `docs/adr/`.

## Product and system

**Alan** — A programmable personal computing environment.
The [North Star](docs/adr/0077-self-hosting-personal-computing.md) is a
self-hosting, malleable environment. Users should be able to inspect and
change behavior in place and develop subsequent versions through Alan.

**alan9** — The system boundary formed by alan9 Kernel, File-Server Services,
Service Manager, Root Agent Process, Agent Runtime Service, hosts, and app
integration conventions.

**Standard Namespace** — The canonical root layout: `/proc`, `/agent`, `/srv`,
`/bin`, `/lib`, `/man`, and `/mnt`.

**alan9 Kernel** — Namespace and mounts, paths, files, descriptors, access
rights, credentials, the Process table, and synthetic `/proc` and `/srv`
devices. It depends only on aP among Alan crates.

**aP** — Alan's byte-oriented file-service protocol. It carries file
operations, directory entries, clone-via-open allocation, and offset-readable
streams without embedding higher-level domain objects.

**Service Manager** — The system Process that starts, stops, restarts, and
supervises services and boot units inside one alan9 instance. It owns system
Process lifecycle beneath the external alan9 Host.

**Boot Unit** — A system-package-owned file describing one system Process
launch, its required descriptors and mounts, dependency ordering, restart
policy, and published handles. Boot Units are read by the Service Manager and
are not Host CLI commands or arbitrary shell scripts.
_Avoid_: Launch profile, Service script

**File-Server Service** — A long-running Process that exports a tree other
Processes can mount or bind into their namespace.

**Package Service** — The File-Server Service that owns installed package
content, catalog state, lifecycle, and namespace projections. It persists only
through its product System Store subtree and never discovers Host directories
implicitly. Its mountable control surface is published at `/srv/package`.

**Quartermaster / `q`** — The product name and `/bin/q` command for package
management. `q` is an ordinary Process over the Package Service file surface;
it is not a Host command plane or a second package authority.
Quartermaster implements [ADR-0074](docs/adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md):
one composable `Package` model (`manuals`, `commands`, `services` with mandatory
`mcp2fs`, and `llm_drivers`), an expanded `/mnt/package` `aP` tree, first-class
`Quartermaster` (`/mnt/package`) and `Memory` (`/mnt/mem`) Desktop Tiles, and
signed TUF/Git-backed remote distribution with `q.lock` pinning and
Permission-Diff gating. Installing a package grants no authority, credential,
or mount.

**First-party provider** — A built-in provider preset:
OpenAI Responses/Codex, ChatGPT, Google Cloud Vertex AI, OpenRouter, and the
subscription/API presets (TypeSafe, Command Code, OpenCode Go/Zen, DeepSeek).
The five built-in pure wire protocol drivers (`openai_chat`,
`openai_responses`, `anthropic_messages`, `gemini_generate_content`,
`decisions_native` per ADR-0065) are directly usable for custom endpoints
(including local no-auth servers and non-secret custom headers) without
requiring a `q` package; Quartermaster (`q`) packages remain the extension hub
for non-standardized or custom inference/decision services and driver presets.
Connection Service still owns profile metadata.
_Avoid_: Default provider list, built-in protocol set

**Service Handle Registry (`/srv`)** — The rendezvous tree where a running file
server posts a mountable handle. Service state belongs in the service's own
tree, not in `/srv`.

**alan9 System Store** — Host-provided durable backing storage partitioned by
the File-Server Services that own packages, rollouts, Memory Stores, Agent
Definitions, and service metadata. Its raw Host OS path is not alan9 identity
or an automatically mounted user file tree.
_Avoid_: Alan home, Workspace state directory, global state file

## Execution

**Process** — A bounded execution with PID, parent, descriptors, credentials,
lifecycle, streams, status, and exit state.

**Process Launch Context** — The parent namespace snapshot plus explicit
mounts, descriptors, immutable package references, credentials, and initial
namespace current directory used to create a Process. It carries execution
context without assigning a workspace identity.
_Avoid_: Workspace binding, Workspace runtime

**Process Reference** — An alan9 boot identity plus PID that names one
specific Process without becoming durable Process identity. It becomes invalid
when the alan9 Host restarts, preventing PID reuse from attaching to a
different Process.
_Avoid_: Session ID, durable Process ID

**Shell Process** — An ordinary command-execution Process with its own credentials,
namespace, descriptors and current directory. The shipped bare Alan entry renders
its Root Agent directly; it does not create an extra Shell Process.
_Avoid_: Host shell session, Runtime console

**Agent Process** — An ordinary Process that conforms to the agent file layout.
Its lifecycle source of truth is `/proc/<pid>` and its AgentFS view is
`/agent/<pid>`.

**Root Agent Process** — The instance-local root of the agent process tree for
one Alan invocation, surfaced through that instance's `/agent/root` after
startup. It coordinates child Agent Processes.

**Agent Executable** — An executable bound into `/bin` that creates an Agent
Process when spawned.

**Agent Definition** — The file tree that supplies an Agent Process persona,
Skills, policy, model selection, and other launch knowledge. It is resolved by
alan9 and passed at Process creation rather than discovered from a Host OS
workspace overlay.
_Avoid_: Agent CLI profile, Workspace agent overlay

**Agent Runtime Service** — The internal File-Server Service that executes
Agent Processes and serves AgentFS.

**Local Entry Service** — A retained entry-service contract for creating a local
command Process from a namespace template. It is not the shipped bare Alan
foreground startup path or the owner of Root Agent lifecycle.
_Avoid_: Local Session Service, Shell Manager

**Host Mount Service** — The Host-backed File-Server Service that owns Host
Mount requests, grants, hostfs exports, revocation, and projection into Process
namespaces. alan9 records use grant identity and namespace paths while the
platform adapter retains raw Host OS paths.
_Avoid_: Workspace Registry, Path permission manager

**Connection Service** — The system File-Server Service that owns LLM
Connection profile metadata, defaults, selection, validation status, and
publication of callable connection trees. Platform credential adapters own
secrets and native login, returning only opaque credential references.
_Avoid_: Host connection registry, Inline provider credentials

**Agent Machine** — Working Tape and transition-local state hosted by a
replaceable Agent Process. It is surfaced through `/agent/<pid>/machine`.

**Tape** — Ordered messages, context items, Tool records, and compaction state
consumed by the transition function.

**Turn** — Currently one user-input generation/Tool loop. ADR-0055 accepts
event-driven Machine advancement with deterministic, evaluation and generation
operations; finite-choice evaluation and one bounded read-only mixed program have
shipped, while general mixed transitions remain unfinished.

**Yield** — A transition pause that exposes a pending request through AgentFS.

**Checkpoint** — Durable Agent Machine evidence tied to a tape root and
execution record. A recoverable Tape checkpoint pins a verified prefix.
A view root or confirmation alone cannot establish that boundary.

**Fork** — Independent continuation from a committed Agent Tape boundary
under new execution authority (ADR-0078). The legacy Workstream fork command
creates work from a quoted result.

**Rollout** — Append-only durable execution evidence. A rollout has its own
identifier and records the Process path that produced it.

**Child Run Registration** — Process-local metadata describing one delegated
child Agent Process launch. Live lifecycle remains authoritative in `/proc`.

## Files, commands, and knowledge

Explicit command and Agent overrides are shipped. Automatic input classification
remains accepted direction and disabled pending qualification.

**Direct Command Execution** — An execution path for a submitted
Host shell script that does not require model generation. Its command
and result share Agent context and remain subject to execution permissions
and governance.
_Avoid_: Unrestricted execution, Host bypass

**Command Override** — The `!` prefix selecting direct command
handling for one submission. It does not establish a persistent input mode.
_Avoid_: Shell session switch, Permission override

**Agent Override** — The `:` prefix selecting Agent interpretation
for one submission. It permits governed actions requested by the user and does
not mean explanation-only or a persistent mode.
_Avoid_: Read-only mode, Conversation session switch

**Interaction Working Directory** — The Agent Process-owned
Host Mount reference and relative location, resolved by the Host adapter to a
native execution directory shared by attached clients and command actions,
changed by a standalone explicit user `cd` in execution order. An individual Agent action's
working directory and script-local `cd` do not implicitly change it.
_Avoid_: Host launch directory, Workspace identity

**Input Routing (accepted target)** — Selection of how a user submission is handled,
using explicit intent or an inferred classification. Selection does not itself
authorize the resulting action.
_Avoid_: Execution authorization, Permission inference

**AgentFS** — The file server mounted at `/agent`. It exposes agent IO,
requests, actions, children, machine state, plans, notices, and streams.

**alan9 Control Command** — A task-oriented executable, primarily
for Agents, that encapsulates internal aP operations under caller-scoped authority.
It reuses service owners and ordinary execution evidence; users need not learn aP.
_Avoid_: Privileged manager API, Protocol operation catalog

**Project File Access** — Agent read/edit/search and native shell
commands use consistent public project paths and the same authorized Host backing
files. Structured adapters resolve paths internally; committed edits are visible
across tools. Virtual services need not be materialized as project files.

**Tool** — A reusable executable installed in the command namespace.
Permissions come from descriptors, access rights, policy, and the selected
execution backend.

**Skill** — A manual-like knowledge package passed to Agent Processes through
an explicit installed-package reference or descriptor. A Skill does not execute
by itself.

**Memory Stores** — File trees that own personal, system-continuity, app, and
mounted-domain memory authority.

**Working Memory** — Process-local continuity material keyed by Process path.

**Episodic Memory** — Durable summaries of prior Agent Process execution.

**Handoff** — A compact file describing current goal, completed work, open
loops, next steps, and evidence references for a later Agent Process.

**LLM Connection** — A resolved provider/model/credential-reference binding
used by an Agent Process. Secret material remains in its owning host store.

## Hosts and apps

**alan9 Host** — The product composition around one alan9 instance. A bare or
redirected Agent-execution invocation boots it in the foreground and owns its
external lifetime; the Service Manager owns internal service and Process
lifecycle. One product System Store / Host Store pair supplies persistent state,
not a shared live runtime. An explicitly targeted client may attach over aP to a
selected live instance.
_Avoid_: Runtime Manager, Session Host, app-owned runtime, per-channel runtime

**alan9 Attachment** — An aP client view of a ready alan9 Standard
Namespace. It discovers Processes and services through stable paths such as
`/agent/root`, `/proc`, and `/srv`, without receiving engine-internal handles or
runtime event receivers.
_Avoid_: Session connection, Runtime handle

**Agent Attachment** — A renderer's view of one Process Reference together
with that renderer's caller-held stream offsets. It owns no Agent Machine or
Process lifecycle state and may be recreated or duplicated without creating a
new Agent Process.
_Avoid_: Agent Session, Runtime snapshot

**Host Command Plane** — The external command surface for alan9 instance
lifecycle, attachment, Host Mount authorization, credentials, and native host
integration. It does not duplicate namespace commands or service control files.

**alan9 Command Plane** — Alan Shell file operations, `/bin` executables, and
service-owned control files used through a Process namespace. Executing a
command creates a Process through `/proc/clone`.
_Avoid_: Manager API, typed runtime command API

**Alan Shell** — The primary file-native interaction model for namespace,
files, Processes, Agent Processes, Tools, Skills, Memory Stores, and services.
Bare `alan` currently opens the file-backed Agent renderer on terminal stdin
and stdout, attaching to `/agent/root`; redirected stdin submits one Agent
task. The renderer is a client of the file-native alan9, not a separate
Process or lifecycle owner. `StdioDriver` remains a Shell library surface and
is not the bare CLI entry path.

**Alan Renderer Host** — A renderer/input host that consumes mounted AgentFS
and `/proc` files and writes to their control surfaces.

**Alan for macOS** — Retired desktop product whose App, helper and shell-core/FFI
source has been removed (ADR-0054). Alan runs in any ordinary terminal; the
terminal is never an owner of alan9 lifecycle or permissions.

**Alan Agent** — An optional Agent Workspace app for inspecting, steering, and
organizing Agent Processes through files.

**Alan App** — An app with an app-owned domain core and an Alan file-server
adapter. Its UI, Tools, and Agent Processes read the same authoritative tree.

**Host-backed capability** — A File-Server Service whose adapter may call
platform frameworks, XPC helpers, device SDKs, or other host-local mechanisms
while keeping the exported file tree authoritative for alan9 clients.

**Host Mount** — A host-authorized hostfs file tree mounted at an alan9 path
inside a Process namespace. The raw Host OS path belongs to the host adapter and
authorization evidence, not to Agent Process identity.
_Avoid_: Workspace root, Project binding

**Host Mount Request** — A Process-scoped request for a Host Mount at an alan9
namespace path. It carries intent and access requirements but no raw Host OS
path, and resolves to one terminal status. The `approved` status additionally
references a Host Mount Grant.
_Avoid_: Host path request, Workspace permission request

**Host Mount Grant** — The Host Mount Service authorization record for a Host
Mount. Its identifier carries no authority; access requires explicitly
projecting the granted file-server handle or mount into a Process namespace.
_Avoid_: Host path binding, Permission ID

## Personal computing (ADR-0068 direction)

**Machine** — The desktop execution location for a boot (this device, its
Local VM or a remote peer). A machine filter only changes what the desktop
shows and the default destination of supported creation commands.
_Avoid_: Active Namespace, implicit sharing

**Project** — The work context identified by a project binding. Several
projects may share one Host. Each tile derives context from its target.
_Avoid_: Global active project, one Host per project

**Process namespace** — The individual Process's file-server mounts and
capabilities. Client browsing and Host grant records have separate scopes.
_Avoid_: Project tree, pooled access across a desktop

**Personal** — The default environment for work without a selected project.
Its visible Memory Stores and services determine what it can access.
_Avoid_: Global Root, implicit access to every project

**Workstream** — Named project work tracked by its Project Ledger. A
persistent stream can resume on a different Process. A one-off stream can
archive with evidence. An ad hoc child can run without a named stream.

**View** — A replaceable presentation of a resource or work target. Its
placement belongs to the client. Multiple views can share an Agent attachment.

**Plumbing** — Rules for resolving a scoped resource and requested operation
to a handler. Opening a reference never grants the handler additional access.

**System 1 and System 2** — Evaluation and deliberative work modes. The
LLM role binds select available capabilities within a Process namespace.
_Avoid_: Kernel Process types, trust levels, mandatory routing stages

## Proactive personal computing (ADR-0070 direction)

**Standing intent** — A goal the user wants Alan to revisit when circumstances
change. Remembering a goal conveys no permission to observe or act.

**Observation** — A change or fact read from an authorized source, with enough
identity to revisit its evidence. An unavailable source leaves a gap in coverage.

**Finding** — An observation checked against a standing intent and the relevant
domain evidence. A finding can be recorded quietly.

**Proposal** — A specific next action offered for a decision, with the evidence
and target revision that justify it. Accepting it does not broaden existing grants.

## Terminal presentation

**Renderer-generated role label** — An Alan-authored category label attached to
displayed content, such as `tool>` or `plan>`. Identical text inside user or Tool
content is literal content, not a role label.

**Action summary** — A compact human-readable presentation of an Action's
operation and known outcome. It is distinct from the Action's retained evidence.

**Read-only activity group** — A presentation of adjacent successful read-only
Actions whose individual identities and results remain distinct.

**Retained detail** — The inspectable evidence behind a presentation summary,
such as an Action result or a particular plan snapshot. It may be truncated or
unavailable without changing the known execution outcome.

## Current implementation names

**Agent Execution Engine (`alan-agent-engine`)** — The current model-call,
Tool, policy, Skill, memory, compaction, and persistence loop in
`crates/agent-engine`.

**Alan terminal UI (`alan-terminal-ui`)** — The linked Ratatui renderer and
input loop in `crates/tui`, backed by AgentFS and `/proc` files.

The former desktop shell-core/FFI implementation has been removed. Ordinary
terminals own spaces, tabs and panes; Alan owns its Process execution.

## Explicit autonomy and continuity (accepted direction)

These terms describe ADR-0060 and its active changes; their new controls are not
shipped by the documentation decision.

**Project Delegation** — An explicit user authorization for a bounded set of
resource/action capabilities associated with project work. Saving it is a separate
choice from approving one operation; it is not a new Process identity.
_Avoid_: Remembered approval, learned permission, project runtime

**Approval Posture** — The user's choice of governed autonomous action decisions
or invocation-local fully trusted execution. It does not describe which resources
an Agent can reach or whether the operating system confines its effects.
_Avoid_: Permission level, System 1 authority

**Execution Isolation** — The actual boundary restricting native execution,
distinguished from unrestricted execution with the launching Host account’s rights.
_Avoid_: Approval mode, guaranteed safety

**Guardian** — The no-tools reviewer that judges eligible Agent-proposed actions
against user intent and policy. Its result is evidence for governance, not a grant.
_Avoid_: Permission owner, privileged System 1 Agent

**Project Continuity Summary** — Inspectable, correctable and deletable derived
context for continuing a project's goals and work, with references to execution
evidence. It contains no permission to resume or repeat actions.
_Avoid_: Persistent Root, project authority, complete checkpoint

**Unplanned Rescue** — Human correction or intervention needed to finish an Agent
task beyond ordinary task clarification and initial authorization, including
runtime/environment repair, corrective steering and operator-authored completion.
_Avoid_: Every human message, normal approval
