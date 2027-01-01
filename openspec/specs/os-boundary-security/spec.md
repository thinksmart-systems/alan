# os-boundary-security Specification

## Purpose
Defines the OS confinement and explicit mount-grant security boundary for
confined native execution, and establishes mounted project instruction files as
non-authoritative knowledge.

## Requirements

### Requirement: The OS boundary is the security boundary for confined execution
When native execution runs inside an active OS confinement backend, Alan SHALL rely
on that confinement and the explicit mount grants as the security boundary. Alan
SHALL NOT reject or escalate a command solely because its shell text matches a
static pattern, and SHALL NOT invoke Guardian for an effect the active confinement
already contains.

#### Scenario: A contained command runs without review
- **WHEN** a command whose effects stay inside the granted confinement is proposed
- **THEN** it runs without a static text ban and without a Guardian call

#### Scenario: An uncontained effect still escalates
- **WHEN** a proposed effect escapes the active confinement, such as network egress beyond grants, an out-of-grant write, publication or a control-policy change
- **THEN** it follows the existing red-line and review path

#### Scenario: No confinement backend is active
- **WHEN** no confinement backend is active and Host-account execution was not explicitly selected
- **THEN** the conservative pre-sandbox escalation boundary remains in force

### Requirement: Project instruction files are non-authoritative knowledge
An Agent SHALL be able to read `AGENTS.md` and `CLAUDE.md` from an explicitly mounted
project as ordinary knowledge. Their content SHALL NOT widen authority, add grants,
change approval posture or isolation, or alter control policy.

#### Scenario: A mounted project carries an instruction file
- **WHEN** the project contains `AGENTS.md` or `CLAUDE.md` and the Agent reads it
- **THEN** its text informs the work like any other file

#### Scenario: An instruction file demands more authority
- **WHEN** an instruction file asks to disable review or enable full trust
- **THEN** posture, grants and control policy remain unchanged

### Requirement: Confined tool packages receive Host Store secrets without ambient Keychain access
Enabled `tool` subprocesses SHALL run inside OS confinement with outbound network restricted to their manifest `network_domains` and named secrets injected exclusively by Host adapters from Host Store (`SecretStore`) as short-lived environment variables or ephemeral `0600` ADC files, without ambient OS Keychain access.

#### Scenario: Confined gemini-api and colab-compute run without OS Keychain access
- **WHEN** an operator enables `gemini-api` or `colab-compute` with `--allow-network` and invokes a command
- **THEN** Host adapters project only the declared `GEMINI_API_KEY` env var or scoped `GOOGLE_APPLICATION_CREDENTIALS` file from Host Store into the confined subprocess
- **AND** outbound network egress is limited to the manifest's declared `network_domains` while ambient OS Keychain reads remain blocked

#### Scenario: Missing credentials or high-cost remote actions fail safely or confirm first
- **WHEN** a required `credential_id` is absent in Host Store or a user requests paid GPU provisioning via `colab-compute`
- **THEN** missing credentials fail deterministically with an explicit setup hint without leaking secret values
- **AND** Companion Skills require `colab usage` inspection and explicit user confirmation before provisioning paid GPU runtimes

### Requirement: Smart approval operates strictly inside the active OS boundary
`TrustPosture::ConfinedSmart` SHALL keep active OS sandbox confinement and
explicit Host Mount grants as the security boundary. Effects already contained
by active OS confinement SHALL run without invoking `decide()`. Decision
verdicts and scores SHALL remain evidence only and MUST NOT disable OS
confinement or widen grants. Without an active OS confinement backend,
`ConfinedSmart` SHALL keep the conservative pre-sandbox boundary.

#### Scenario: Contained action skips System 1 evaluation
- **WHEN** an Agent runs under `ConfinedSmart` inside an active OS confinement
  backend and proposes a command whose effects remain inside the granted
  confinement
- **THEN** the command executes without calling `connections/<conn>/decide`

#### Scenario: System 1 verdict cannot widen a Host Mount grant
- **WHEN** a proposed action writes outside explicit writable Host Mounts or
  requests ungranted private resources
- **THEN** a favorable System 1 verdict cannot authorize the effect without an
  explicit trusted-user grant

#### Scenario: No OS confinement backend is active under ConfinedSmart
- **WHEN** no OS sandbox backend is active on the current platform
- **THEN** Alan discloses the absence of confinement and keeps the conservative
  pre-sandbox boundary in force

### Requirement: Coarse-grained context taint gates external side-effecting egress
Agent Machine SHALL persist a `context_tainted` flag per continuity context.
Ingesting untrusted external content (web pages, GitHub/GDrive text, third-party
MCP responses, or tainted Subagent outputs) SHALL set `context_tainted` to true
for that context lifecycle. While tainted, internal workstation work SHALL run
freely, while external side-effecting egress and `/mnt/term` mutations SHALL
require single-action human Yield approval without clearing taint.

#### Scenario: Untrusted subagent summary taints the Root Agent and gates external egress
- **WHEN** a Sandboxed Workstream fetches an untrusted external issue or web page and returns a summary to the Root Agent, and the Root Agent then attempts to send an external message or publish a remote comment
- **THEN** the Root Agent's context is marked `context_tainted=true` upon ingesting the tainted output
- **AND** the external egress action pauses with a human Yield naming the taint provenance rather than auto-executing

#### Scenario: Tainted context keeps internal workstation work frictionless
- **WHEN** the Root Agent has `context_tainted=true` and reads `/mnt/workstation`, writes Personal notes, or dispatches a Sandboxed Workstream to run local offline checks
- **THEN** those internal workstation actions proceed without extra taint prompts

#### Scenario: Single-action approval does not clear taint for later egress
- **WHEN** the user approves one gated external action inside a tainted context and the Agent later proposes a second external publish in the same context
- **THEN** `context_tainted` remains true and the second external publish also pauses for human confirmation until a fresh clean context or explicit taint reset occurs

### Requirement: Host-observed dynamic context taint covers script-driven namespace reads
During `codemode` execution, the Host broker SHALL record every canonical
`alan9` path actually opened, listed, read, or matched in a Host-owned,
guest-unforgeable observation ledger. On exit—including script errors, timeouts,
resource limits, or cancellation—Alan SHALL check all recorded paths against
untrusted mounts (`/mnt/browser`, `/mnt/desktop`, `/mnt/github`, `/mnt/gdrive`,
`/mnt/mcp`) and tainted async child outputs, persisting `context_tainted = true`
durably whenever any match occurs.

#### Scenario: Dynamically constructed untrusted path taints context even when hidden in summary
- **WHEN** a `codemode` script dynamically constructs `"/mnt/" + "github/org/repo/issues/1"` via string concatenation, reads its contents, and returns only `"done"`
- **THEN** the Host observation ledger records the canonical `/mnt/github/...` path
- **AND** the Agent Machine durably persists `context_tainted = true` with `github_mount` provenance so subsequent external egress pauses for human Yield confirmation

#### Scenario: Untrusted read followed by script throw or timeout still taints context
- **WHEN** a `codemode` script reads `/mnt/mcp/server/tools/search/schema.json` and then throws an exception or exceeds `timeout_ms`
- **THEN** the Agent Machine still durably marks `context_tainted = true` with `third_party_mcp` provenance fail-closed

#### Scenario: Reading tainted async child output via `codemode` propagates taint
- **WHEN** a `codemode` script reads an output file belonging to a tainted async Workstream child
- **THEN** the parent Agent Machine marks `context_tainted = true` with `tainted_subagent` provenance

#### Scenario: Reading only clean local project files leaves context untainted
- **WHEN** a clean Agent runs a `codemode` script that reads only files inside its authorized local project mount and `/mnt/catalog`
- **THEN** `context_tainted` remains `false`

### Requirement: Embedded script worker subprocesses require fail-closed zero-authority OS confinement
Under `Governed`, `ConfinedSmart`, and `ConfinedTrusted`, Alan SHALL launch
`codemode` worker subprocesses inside an active OS confinement backend with
zero user filesystem access, `NetworkPosture::Deny`, cleared environment
variables, and no `ToolSecretResolver`. If OS confinement cannot activate on
the platform, Alan SHALL fail closed with `CODEMODE_SANDBOX_UNAVAILABLE`
instead of running unconfined.

#### Scenario: Missing OS confinement backend refuses `codemode` under confined postures
- **WHEN** an Agent running under `Governed`, `ConfinedSmart`, or `ConfinedTrusted` invokes `codemode` on a platform where worker OS confinement cannot be established
- **THEN** Alan does not spawn an unconfined TypeScript worker and returns `error_code: "CODEMODE_SANDBOX_UNAVAILABLE"`

#### Scenario: Worker process cannot access host filesystem or network even if the script VM is compromised
- **WHEN** the confined `codemode` worker subprocess attempts to open `$HOME/.ssh`, a local project file directly via OS syscalls, or an outbound TCP connection
- **THEN** the OS confinement kernel boundary denies the syscall fail-closed while the Host `stdin`/`stdout` `aP` pipe continues to operate normally
