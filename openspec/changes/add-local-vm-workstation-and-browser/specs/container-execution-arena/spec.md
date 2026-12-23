## ADDED Requirements

### Requirement: Persistent local VM Workstation provides a dual-volume Mode B host
Alan SHALL provide a persistent Local VM Workstation placement backend (using
Apple Silicon `Virtualization.framework`/`apple/container` on macOS or KVM on
Linux) exposing `Personal` Root and Sandboxed Workstreams over the same `aP`
Workstation Host contract. The VM SHALL pair a snapshottable, rollbackable
private persistent virtual disk with an optional host-side
Secret-Guard-filtered read-only host projection, keeping host mutations strictly
behind reviewed Workstream promotion.

#### Scenario: Single-Mac user boots, snapshots, and rolls back a Local VM Workstation
- **WHEN** the user creates a Local VM Workstation, snapshots it, runs a destructive command inside the VM personal space, and invokes rollback
- **THEN** the VM Workstation restores cleanly to the snapshot state
- **AND** primary-Mac files outside the VM remain completely untouched

#### Scenario: VM Workstation reads guarded host files without receiving host secrets
- **WHEN** the optional read-only host projection is enabled on a Local VM Workstation and `Personal` Root reads ordinary project files and attempts to read `~/Library` or `.env`
- **THEN** ordinary host files are readable read-only through the host-side Secret Guard
- **AND** Layer 1 paths remain absent, Layer 2 files fail with `secret-redacted`, and direct writes to the host projection fail closed

#### Scenario: VM Workstream edits promote back to a host repo only after review
- **WHEN** a Workstream inside the Local VM Workstation modifies a checked-out host repository copy and completes verification
- **THEN** the source host repository remains unchanged until the operator explicitly reviews and promotes the verified patch on the Host
