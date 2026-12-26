## ADDED Requirements

### Requirement: Local replicas stay under app ownership

An app offering local replication SHALL keep local reads and commits
independent of peer availability. Its mounted view SHALL reflect its own
committed state. Alan SHALL NOT convert ordinary remote mounts into caches
or queue file writes for replay.

#### Scenario: Peer sleeps during local work
- **WHEN** a peer is unreachable and the user saves a change in the local app
- **THEN** the app can reopen the change after restart without a live peer
- **AND** an authorized local mount reads the same result
- **AND** access to the unavailable peer tree reports failure

#### Scenario: Devices never overlap
- **WHEN** an app deposits records in durable storage and disconnects before the recipient starts
- **THEN** the recipient can import through its own app without attaching to the sender
- **AND** the deposit alone supplies no evidence of recipient application

### Requirement: Replication uses explicit endpoints and conveys no execution rights

Alan-mediated exchange SHALL use only app-designated files under current
source and destination permissions. Imported data SHALL NOT create grants,
start work, approve requests or cause replay of live file operations.

#### Scenario: Reader access without exchange authority
- **WHEN** a Process can inspect a mounted app but lacks access to its import endpoint
- **THEN** import fails without modifying app state, even for a paired peer

#### Scenario: Revocation interrupts transfer
- **WHEN** a peer is revoked after a read and before another operation on that peer
- **THEN** further access through that peer fails under the remote access contract
- **AND** the transfer cannot fall back to a broader namespace or a stored grant

#### Scenario: Imported intent stays inert
- **WHEN** a copied record contains a task, resource path and prior approval
- **THEN** import creates no Process, mount, scheduled execution or approval
- **AND** acting on it requires a separate operation under current authority

### Requirement: Transfer outcomes preserve uncertainty

A transferring client SHALL distinguish confirmed storage from confirmed
application and SHALL preserve unknown outcomes across reconnect. An app
accepting redelivery SHALL apply the same identified record at most once.

#### Scenario: Destination commits before the response is lost
- **WHEN** an import commits and the connection drops before acknowledgement
- **THEN** the sender reports an unknown outcome until reconciled
- **AND** reconciliation with the same record leaves one committed result
- **AND** reattachment replays no command or control write
