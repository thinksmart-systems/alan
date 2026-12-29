# host-directory-mounts Specification

## Purpose
Defines confined host-directory aP file servers and the projection of declared
host mounts into Process namespaces and Tool sandbox specifications.
## Requirements
### Requirement: Host directories can be mounted as aP file trees
alan9 SHALL provide a host-directory-backed aP file server that exposes a
declared host directory as an ordinary mountable file tree. The server SHALL keep
all file operations confined below the declared host root and SHALL return aP
errors rather than leaking host filesystem implementation details.

#### Scenario: Reading a mounted host file
- **WHEN** a host directory containing `notes/today.txt` is mounted at
  `/mnt/project`
- **THEN** an aP client can walk `/mnt/project/notes/today.txt`
- **AND** opening and reading that fid returns the host file bytes

#### Scenario: Directory listings expose child names
- **WHEN** an aP client reads a mounted host directory
- **THEN** the server returns the directory's child names in a stable textual
  listing

#### Scenario: Path traversal cannot escape the host root
- **WHEN** a path resolves through `..` segments or symlinks outside the declared
  host root
- **THEN** the host directory file server rejects the operation
- **AND** no host file outside the declared root is read, written, created, or
  removed

### Requirement: Host mount declarations project into the namespace
alan9 SHALL assemble host directory mounts from human/config declarations
outside the agent's control. Each declaration SHALL include an aP namespace path,
a host path, and an access level. Applying the declaration SHALL mount a
`HostDirFs` at the namespace path with the declared `Access`.

#### Scenario: Writable host declaration becomes writable namespace mount
- **WHEN** a human/config declaration mounts host path `/host/project` at
  `/mnt/project` with write access
- **THEN** `/mnt/project` is reachable through the namespace
- **AND** aP writes through that mount are permitted subject to normal file-server
  path confinement

#### Scenario: Read-only host declaration masks mutation
- **WHEN** a human/config declaration mounts host path `/host/docs` at
  `/mnt/docs` with read-only access
- **THEN** `/mnt/docs` is reachable through the namespace for walk/read/stat
- **AND** write, create, and remove operations through that mount are rejected
  by namespace access enforcement

### Requirement: Host files are invisible by default
Host directories SHALL enter a Process namespace only through Host Mount Service
without exposing raw Host OS paths. For the canonical Workstation Host's
Root Agent (excluding `--isolated` and `--ephemeral` runs), Alan SHALL
mount the configured Workstation Read Root (default `$HOME`, narrowable or
disableable) read-only at `/mnt/workstation` under the Two-Layer Secret Guard.
Workstreams, writable mounts, and isolated runs SHALL remain invisible by
default until granted or leased.

#### Scenario: Alan starts inside a Host directory
- **WHEN** the CLI is launched with that directory as Host cwd
- **THEN** launching in that directory does not implicitly create a writable project mount or expose it inside isolated runs or Workstreams until explicitly granted or leased through Host Mount Service

#### Scenario: Root Agent on the canonical Workstation Host starts with guarded read visibility
- **WHEN** the user boots the canonical Workstation Host without narrowing configuration
- **THEN** the Root Agent can read ordinary files under `/mnt/workstation` while Layer 1 and Layer 2 Secret Guard rules remain enforced
- **AND** writes under `/mnt/workstation` fail closed while `Personal` Memory and scratch remain writable

#### Scenario: Isolated invocation or Workstream keeps Host files invisible by default
- **WHEN** `alan --isolated` boots or a new Sandboxed Workstream spawns for one project
- **THEN** ungranted Host directories remain absent from its namespace until explicitly granted or leased through Host Mount Service

### Requirement: Host Mount projection is service-mediated
alan9 SHALL route all runtime Host directory authorization, hostfs export,
live namespace projection, revocation, and sandbox derivation through Host Mount
Service. Host renderers MAY answer native authorization requests but MUST NOT
maintain a second grant registry.

#### Scenario: CLI authorizes a path
- **WHEN** CLI Host Command Plane approves a Host directory
- **THEN** its adapter returns the export to Host Mount Service
- **AND** only the service publishes alan9-visible grant state

### Requirement: macOS is a Host Mount native adapter
Platform Host adapters SHALL supply native directory authorization and hostfs exports
at the alan9 Host and Host Command Plane boundary to Host
Mount Service independently of the desktop product. The Rust macOS Host
adapter remains the current native authorization and export boundary for
standalone CLI/Host use; removed desktop presenters are not the durable grant
or platform adapter owner.

Raw Host OS paths and security-scoped handles SHALL remain in the platform
adapter and MUST NOT appear in Agent-visible grant files. Host Mount Service
SHALL remain the sole grant registry and projection/revocation owner.

#### Scenario: Agent requests a read-only directory
- **WHEN** the user approves it through an authorized macOS platform adapter
- **THEN** Host Mount Service receives a read-only export result
- **AND** the Agent sees only its alan9 mount path and grant metadata

#### Scenario: CLI uses the native mount adapter
- **WHEN** the standalone CLI approves a Host Mount on macOS
- **THEN** the Rust platform adapter preserves explicit consent, access scope,
  confinement and revocation through Host Mount Service
- **AND** neither terminal cwd nor terminal-host pane identity grants directory access

### Requirement: Two-Layer Secret Guard enforces structural exclusion and filename redaction
`HostDirPolicy` and native OS confinement SHALL enforce a non-bypassable
Two-Layer Secret Guard on Workstation and delegated Host mounts. Layer 1
structural exclusions (`~/Library/` on macOS, CLI credential trees, and Alan
stores) SHALL be hidden from `readdir`, denied on `walk`, and non-escalatable.
Layer 2 secret-named files SHALL stay visible in `readdir` while failing
`open`/`read` as `secret-redacted`, permitting only single-use human overrides.

#### Scenario: Layer 1 credential directories are invisible and non-escalatable
- **WHEN** the Root Agent lists `/mnt/workstation` or attempts to walk or request `/mnt/workstation/Library/Keychains` or `/mnt/workstation/.ssh/id_ed25519`
- **THEN** `Library`, `.ssh`, `.aws`, `.gnupg`, `.kube`, `.config/gh`, `.config/gcloud`, `.docker`, `.cargo/credentials*`, `.npmrc`, `.netrc`, `.pypirc`, and Alan stores are omitted from `readdir`, `walk` fails with `NoAccess`, and any `request_mount` targeting them fails closed without creating a pending request

#### Scenario: Layer 2 secret files stay visible in listings and fail read as secret-redacted
- **WHEN** the Root Agent or a Workstream lists a mounted repository containing `.env`, `.env.example`, and `private.key` and opens them for reading
- **THEN** all filenames appear in `readdir`, `.env.example` (like `.env.sample` and `.env.template`) reads normally, and opening `.env`, `*.pem`, `*.key`, `*.p12`, or `*credentials*.json` fails with `secret-redacted` without leaking file contents

#### Scenario: Single-file Layer 2 override is explicit and non-persistent
- **WHEN** an Agent explicitly requests reading one Layer 2 `secret-redacted` file and the user approves that single-use Yield
- **THEN** the Host permits one bounded read of that specific file without creating a standing delegation or widening access to sibling secret files

### Requirement: Workstation discovery catalog exposes logical targets without raw Host paths
The canonical Workstation Host SHALL mount a read-only `/mnt/catalog` tree
describing known Workstation repositories, enabled FileServers, installed
services, and active Workstream summaries using logical catalog identifiers and
alan9 mount paths without raw Host OS paths.

#### Scenario: Workstream discovers a sibling repository via /mnt/catalog
- **WHEN** a Sandboxed Workstream reads `/mnt/catalog` to locate a sibling crate needed for type inspection
- **THEN** `/mnt/catalog` returns logical entries and metadata without exposing raw Host OS filesystem paths
