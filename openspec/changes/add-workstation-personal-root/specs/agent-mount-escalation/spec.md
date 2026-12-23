## ADDED Requirements

### Requirement: User-initiated Workstreams may receive zero-prompt JIT Read-Only Leases
When a user-initiated Workstream (including a Tier A MicroVM arena) invokes
`request_mount` (`read_only`) for a logical `/mnt/catalog` or `/mnt/workstation`
subtree covered by `Personal` Root's active Workstation Read Root outside Secret
Guard exclusions, Host Mount Service SHALL project a Workstream-bound read-only
lease without a human Yield. Externally triggered workers, write requests,
out-of-domain paths, and Layer 2 overrides SHALL still require human Yield.

#### Scenario: User-initiated coding Workstream borrows a sibling repo read-only without prompting
- **WHEN** a user-initiated Workstream editing one repository calls `request_mount` (`read_only`) referencing a sibling repository listed in `/mnt/catalog`
- **THEN** Host Mount Service validates the target against Personal Root's Workstation Read Root and Secret Guard, projects the read-only mount (or read-only Guest FUSE tree for Tier A MicroVM) immediately without emitting a human Yield, and records an auditable lease bound to that Workstream

#### Scenario: Write escalation on a leased sibling repo pauses for human approval
- **WHEN** a Workstream holding a JIT Read-Only Lease calls `request_mount` with `read_write` access on that sibling repository
- **THEN** Host Mount Service creates a `pending` request and pauses the turn with a human Yield until explicitly approved

#### Scenario: Event-triggered automated worker cannot obtain a zero-prompt JIT Read-Only Lease
- **WHEN** an automated worker spawned by an external trigger (such as a GitHub issue event) calls `request_mount` (`read_only`) for another Workstation repository
- **THEN** Host Mount Service refuses automatic derivation and requires explicit human authorization or manifest allowlisting

#### Scenario: Revoking a JIT Read-Only Lease invalidates access immediately
- **WHEN** the user revokes an active JIT Read-Only Lease or the Workstream exits
- **THEN** subsequent `aP` and sandbox reads through that lease fail closed immediately
