## ADDED Requirements

### Requirement: Two-Layer Secret Guard enforces structural exclusion and filename redaction
`HostDirPolicy` and native OS confinement SHALL enforce a non-bypassable
Two-Layer Secret Guard on Workstation and delegated Host mounts. Layer 1
structural exclusions (`~/Library/` on macOS, CLI credential trees, and Alan
stores) SHALL be hidden from `readdir`, denied on `walk`, and non-escalatable.
Layer 2 secret-named files SHALL stay visible in `readdir` while failing
`open`/`read` as `secret-redacted`, permitting only single-use human overrides.

#### Scenario: Layer 1 credential directories are invisible and non-escalatable
- **WHEN** `Personal` Root lists `/mnt/workstation` or attempts to walk or request `/mnt/workstation/Library/Keychains` or `/mnt/workstation/.ssh/id_ed25519`
- **THEN** `Library`, `.ssh`, `.aws`, `.gnupg`, `.kube`, `.config/gh`, `.config/gcloud`, `.docker`, `.cargo/credentials*`, `.npmrc`, `.netrc`, `.pypirc`, and Alan stores are omitted from `readdir`, `walk` fails with `NoAccess`, and any `request_mount` targeting them fails closed without creating a pending request

#### Scenario: Layer 2 secret files stay visible in listings and fail read as secret-redacted
- **WHEN** `Personal` Root or a Workstream lists a mounted repository containing `.env`, `.env.example`, and `private.key` and opens them for reading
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

## MODIFIED Requirements

### Requirement: Host files are invisible by default
Host directories SHALL enter a Process namespace only through Host Mount Service
without exposing raw Host OS paths. For the canonical Workstation Host's
`Personal` Root (excluding `--isolated` and `--ephemeral` runs), Alan SHALL
mount the configured Workstation Read Root (default `$HOME`, narrowable or
disableable) read-only at `/mnt/workstation` under the Two-Layer Secret Guard.
Workstreams, writable mounts, and isolated runs SHALL remain invisible by
default until granted or leased.

#### Scenario: Alan starts inside a Host directory
- **WHEN** the CLI is launched with that directory as Host cwd
- **THEN** launching in that directory does not implicitly create a writable project mount or expose it inside isolated runs or Workstreams until explicitly granted or leased through Host Mount Service

#### Scenario: Canonical Workstation Personal Root starts with guarded read visibility
- **WHEN** the user boots the canonical Workstation Host without narrowing configuration
- **THEN** `Personal` Root can read ordinary files under `/mnt/workstation` while Layer 1 and Layer 2 Secret Guard rules remain enforced
- **AND** writes under `/mnt/workstation` fail closed while `Personal` Memory and scratch remain writable

#### Scenario: Isolated invocation or Workstream keeps Host files invisible by default
- **WHEN** `alan --isolated` boots or a new Sandboxed Workstream spawns for one project
- **THEN** ungranted Host directories remain absent from its namespace until explicitly granted or leased through Host Mount Service
