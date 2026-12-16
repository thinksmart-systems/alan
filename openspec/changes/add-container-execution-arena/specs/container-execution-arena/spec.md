# Spec Delta

## Purpose

Defines Alan's cross-platform `ExecutionArena` isolation contract: Host-trusted control plane with
per-workstream credential-free microVM/container execution on macOS (`apple/container`) and Linux
(`libkrun`/`crun`), `VirtioFS` CoW workspaces, optional vetted dependency snapshots, and `aP over vsock` Guest
FUSE namespace projection.

## ADDED Requirements

### Requirement: Control plane and credentials stay on Host while tool execution runs in `ExecutionArena`
Alan SHALL keep `alan9 Kernel`, `Agent Execution Engine`, policy/budget enforcement, rollout
evidence, and `Connection Service` credentials on the Host. Container execution SHALL disable direct networking, exclude secrets and restrict service access to mediated grants.

#### Scenario: Arena process has zero credentials and no direct network egress
- **WHEN** a tool command runs inside a Tier A or Tier B `ExecutionArena`
- **THEN** no LLM API keys, OAuth tokens, or host `$HOME` directories exist inside the container
- **AND** direct outbound TCP/UDP connections fail because the arena defaults to `--network none`

### Requirement: Scoped `aP` namespace projects into the container via socket and Guest FUSE
`AlanOsHost` SHALL expose a per-workstream capability-scoped `aP` socket into `/run/alan/ap.sock`
(via a verified bidirectional stream on Apple Containers or `AF_VSOCK` / bind-mount on Linux), and
`alan-guest-mount` SHALL mount it via Linux Guest FUSE so containerized processes access allowed
`/mnt/*` services as ordinary POSIX files.

#### Scenario: Container process accesses Host-authenticated `fileserver` without holding secrets
- **WHEN** a containerized process reads `/mnt/metrics/summary.json` or `/mnt/github/...` granted in
  its workstream allowlist
- **THEN** the request traverses `Guest FUSE -> aP socket -> Host alan-kernel -> Host fileserver`
- **AND** all OAuth credentials and `network_domains` egress remain strictly on the Host

### Requirement: Isolation is independently enforced and reported

The Host SHALL verify the effective isolation minimum before launch and on restart, including any stronger user request. Report required and effective isolation, workspace type and service scope separately in status and Inspector.

#### Scenario: Explicit offline Rust check
- **WHEN** a caller supplies `isolation: "microvm"` and relative Rust `inputs` to `bash`
- **THEN** read only those regular project files through the current Process namespace, recheck the grant and execute offline in a disposable clone or refuse
- **AND** return the guest exit status without retrying natively, exporting Host secrets or applying guest edits

#### Scenario: Offline shell on Linux KVM
- **WHEN** a Linux Workstream requires a microVM and the Host admits an offline check
- **THEN** run under an unprivileged user namespace with KVM, a private guest kernel and only sanitized CoW inputs
- **AND** disable direct and Host-proxied networking. Confirm guest execution before reporting `linux-kvm`, including for a nonzero exit. Never retry the command outside the VM.

#### Scenario: Linux guest with a delegated service
- **WHEN** a KVM Workstream has an explicitly delegated service
- **THEN** attach only that scoped aP projection through one private vsock mapping without Internet or ambient Unix socket forwarding
- **AND** serve only the VMM for that invocation. Reject reads through open descriptors after revocation, and remove the socket and workspace after cancellation.

#### Scenario: Explicit shared-kernel shell on Linux
- **WHEN** a Linux Workstream requests `oci` with explicit inputs and policy permits a shared kernel
- **THEN** run the command with rootless crun in private user, mount, PID and network namespaces under seccomp, with no capabilities or direct networking, or refuse
- **AND** report `rootless-oci` only after verified startup. Project delegated services through a private socket only for that run. Enforce the same revocation, private cache, cleanup and promotion rules as for KVM.

#### Scenario: Required virtualization is absent
- **WHEN** an untrusted build, third-party Agent binary or explicit policy requires a microVM and no qualified backend exists
- **THEN** refuse launch with a reason even if a native sandbox, CoW workspace or rootless OCI runtime is available

#### Scenario: A weaker request cannot downgrade a Workstream
- **WHEN** the Host launch context, parent Workstream, persistent record or explicit command asks for `sandbox`, `oci` or `microvm`
- **THEN** use the strongest minimum, recheck the actual backend at command dispatch and preserve a Workstream minimum across resume
- **AND** a scheduled resume refuses a restricted Workstream before changing its record or checkpoint if the scheduler cannot enforce that minimum
- **AND** a path guard or Host-account execution cannot satisfy `sandbox`
- **AND** a package-supplied child Agent or independent build contender requires `microvm` for command execution. Refuse unsupported binaries before native launch.

#### Scenario: Inspect the last completed shell command
- **WHEN** a shell command returns a verified execution result, including a nonzero exit
- **THEN** the Host publishes its required minimum, actual backend, workspace mode and guest service scope at read-only `/proc/<pid>/isolation` for the command and calling Process, preserving lifecycle `status`
- **AND** TUI Status and Inspector Context show that Process's last observed result separately from workspace backing and Host defaults. Missing data is unknown. Never use credentials, command output, mount access or a requested minimum as proof of execution.

#### Scenario: Trusted native work
- **WHEN** policy and task permit native execution and its required sandbox is verified
- **THEN** report the actual native sandbox. A write by itself does not mandate virtualization or widen a grant

### Requirement: Guest state has a bounded lifetime

Guests SHALL receive only a scoped workspace clone, optional vetted read-only dependency cache, private scratch and mediated services. Host review and authorization SHALL precede applying output to the original.

#### Scenario: Workspaces share dependencies
- **WHEN** parallel guests use the same project cache
- **THEN** neither can modify shared dependencies, access unrelated files or import host credentials
- **AND** only a reviewed snapshot for the granted project, pinned toolchain and isolation tier is eligible. Links, hidden files and configuration files are refused before execution.
- **AND** Cargo, pnpm and pip write to per-run caches in the disposable workspace. No cache writes survive into a concurrent or subsequent run.

#### Scenario: An offline development task exits
- **WHEN** a guest edits the workspace and runs tests, succeeds, fails or is cancelled
- **THEN** the source project stays unchanged until explicit promotion
- **AND** the Host reclaims guest resources and private scratch on every exit path

#### Scenario: Promote reviewed text from an isolated Workstream
- **WHEN** a guest prints a proposed change and the Workstream stages that text in its own CoW mount
- **THEN** the guest tree is discarded and the original remains unchanged through handoff
- **AND** the native Host operator can apply only the reviewed handoff from the live instance using its workspace and patch references. Recheck the source write grant and refuse a superseded patch, changed workspace or conflicting Host edit. Neither guest output nor completion authorizes promotion.

#### Scenario: A grant is revoked
- **WHEN** a guest retains a service handle during revocation
- **THEN** deny subsequent operations including on existing handles and tear down the broker and scratch on exit without merging artifacts
