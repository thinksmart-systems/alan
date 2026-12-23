## ADDED Requirements

### Requirement: Directional peer import mounts paired peer trees under `/mnt/peer/<alias>`
An `alan9` Host SHALL mount a paired peer's exported `aP` namespace tree over
`alan/ap/1` at `/mnt/peer/<alias>` inside the canonical host namespace or a
targeted Process namespace, managed via `HostCommandPlane` (`mount_peer`,
`unmount_peer`, `list_peer_mounts`) and CLI (`alan remote mount|unmount|mounts`).
Peer import SHALL remain strictly directional and SHALL NOT expose the local
namespace back to the remote peer.

#### Scenario: Peer A directionally mounts Peer B at `/mnt/peer/studio`
- **WHEN** Peer A runs `alan remote mount <peer-b> --as studio` against a paired Peer B
- **THEN** Peer A's local namespace exposes Peer B's exported tree at `/mnt/peer/studio`
- **AND** Peer B's namespace receives no mount or view of Peer A's files or Processes
- **AND** `alan remote unmount studio` unmounts `/mnt/peer/studio` and closes the underlying Iroh transport

#### Scenario: Targeted Process peer mount remains isolated to that Process
- **WHEN** Peer A runs `alan remote mount <peer-b> --as studio --target-pid <pid>`
- **THEN** only the targeted Process's `LiveNamespace` receives `/mnt/peer/studio`
- **AND** `alan remote unmount studio --target-pid <pid>` removes it cleanly

### Requirement: Explicit, revocable reverse export mounts bounded client trees at `/mnt/term/<name>`
Over `alan/ap/1`, a remote client with an active lease SHALL be permitted to
open an explicit reverse-export stream
(`export <lease_id> <name> <read-only|read-write>\n`) backed by a bounded local
`FileServer`. The remote host SHALL mount it strictly inside that lease's
namespace at `/mnt/term/<name>`, enforce fail-closed read-only access, hide it
from `/agent/root` and unrelated Processes, and unmount it on stream close,
detach, expiry, or revocation.

#### Scenario: Remote attach with `:ro` and `:rw` exports exposes `/mnt/term/<name>` only to that lease
- **WHEN** Peer A attaches to Peer B with `--export docs=<dir-a>:ro` and `--export scratch=<dir-b>:rw`
- **THEN** Peer B's remote lease lineage reads `/mnt/term/docs` and `/mnt/term/scratch`
- **AND** writes to `/mnt/term/docs` fail closed while writes to `/mnt/term/scratch` succeed on Peer A's directory
- **AND** `/agent/root` and unrelated local Processes on Peer B cannot see `/mnt/term/docs` or `/mnt/term/scratch`

#### Scenario: Stream close, lease detach, expiry, or peer revocation immediately unmounts `/mnt/term/<name>`
- **WHEN** the client closes the reverse-export stream, detaches or expires the lease, or Peer B revokes Peer A
- **THEN** Peer B immediately unmounts `/mnt/term/<name>` from the remote lease namespace
- **AND** peer revocation or lease expiry also terminates the remote Process lineage as required by `remote-access-service`
