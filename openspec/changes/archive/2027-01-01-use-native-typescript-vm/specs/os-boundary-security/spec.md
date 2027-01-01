## MODIFIED Requirements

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

#### Scenario: Worker process cannot access host filesystem or network even if JS VM is compromised
- **WHEN** the confined `codemode` worker subprocess attempts to open `$HOME/.ssh`, a local project file directly via OS syscalls, or an outbound TCP connection
- **THEN** the OS confinement kernel boundary denies the syscall fail-closed while the Host `stdin`/`stdout` `aP` pipe continues to operate normally
