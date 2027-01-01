## ADDED Requirements

### Requirement: Each export connection owns its fids
Each connection SHALL isolate its wire fids and independently bound pending and live handles and actual buffered bytes. Orderly closure, EOF, malformed frames, revocation, cancellation and shutdown SHALL discard every uncommitted fid owned by that connection.

#### Scenario: Two clients reuse a number
- **WHEN** two connections use the same fid number on one FileServer and one disconnects
- **THEN** only that connection loses its staged writes, pending allocations and leases
- **AND** the other can still commit once

#### Scenario: Admission reaches a limit
- **WHEN** a request would exceed a connection budget
- **THEN** it fails before exceeding the limit and released resources restore capacity

#### Scenario: A commit acknowledgement is lost
- **WHEN** the exporter accepts an explicit Clunk and loses the connection before replying
- **THEN** the owner finishes that commit once and teardown cannot issue a competing release
- **AND** the caller treats the outcome as unknown and never retries automatically

### Requirement: Peers agree on safe document release before staging
The wire format SHALL reject incompatible document writers before accepting staged data in either direction. Discard SHALL have a distinct operation and SHALL never fall back to Clunk or Remove.

#### Scenario: Only one peer supports Discard
- **WHEN** a legacy client writes to a current export or a current client writes to a legacy export
- **THEN** the operation fails before dirtying a document and compatible read-only traffic retains its framing

### Requirement: Bounded reads preserve bytes
Both ends SHALL enforce the encoded frame limit including the delimiter. Clients SHALL bound reads by the caller's byte budget and distinguish short progress, EOF, cancellation and failure.

#### Scenario: A result spans frames
- **WHEN** a caller reads binary bytes or a dynamic listing across short replies
- **THEN** the result matches the local bytes or reports a failure if the limit is exceeded
- **AND** no oversized frame or silently truncated success is emitted
