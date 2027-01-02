## ADDED Requirements

### Requirement: Command observations survive Workstation replay

The execution owner SHALL bind the effective minimum, actual backend, workspace
and service scope to the completed command using `CommandIsolation`. It SHALL
keep this evidence separate from stdout and model-visible Tool results.

#### Scenario: Two commands complete on a persistent VM
- **WHEN** the Host observes a completed command, including a nonzero exit
- **THEN** the command and caller expose the observation at `/proc/<pid>/isolation` for TUI and GUI clients
- **AND** replay retains that command's own observation even after the caller runs another command

#### Scenario: A launch has no verified completion
- **WHEN** the launch is refused or interrupted before completion, or a legacy record lacks evidence
- **THEN** the attempt has no inferred backend and leaves the last verified observation intact

### Requirement: Guest FUSE keeps scoped service reads bounded

Guest FUSE SHALL expose only delegated read-only projections with permissions
and executable metadata consistent with the workload identity and effective
rights. It SHALL bound live nodes and handles independently of past lookups.

#### Scenario: A long-lived Guest enumerates a large directory
- **WHEN** a workload reads successive pages of an unchanged directory while other files remain open
- **THEN** listing resumes without omissions or duplicates and a transport failure returns an error
- **AND** forgetting a name preserves open handles until close and releases unused nodes and fids

#### Scenario: A delegated view ends
- **WHEN** authority is revoked or the Guest is cancelled
- **THEN** outstanding handles grant no further reads and teardown releases the projection

### Requirement: Offline Guest development is qualified per delivered artifact

A supported Guest build SHALL use the verified Host and Guest inputs shipped
for that platform, a pinned toolchain and the approved private workspace.

#### Scenario: A packaged Guest runs an offline Rust test
- **WHEN** a caller supplies the scoped project inputs for a minimal offline build
- **THEN** qualification records artifact identities, tool versions, backend, test outcome and unchanged source
- **AND** success, failure and cancellation release private resources without automatic promotion

#### Scenario: A required artifact is missing
- **WHEN** a required boot input or toolchain cannot be verified
- **THEN** the Host reports the missing prerequisite and refuses that workload without a weaker retry
