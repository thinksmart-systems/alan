# Design: Plan 9-Style Bidirectional Peer Mounts (M4)

## Overview

M4 completes the Plan 9 namespace symmetry described in ADR-0028 D12 without
introducing a second remote object model or weakening directional isolation:

- **Directional import (`/mnt/peer/<alias>`)**: Peer A opens an outbound
  `alan/ap/1` attachment to paired Peer B (`IrohRemoteClient::connect_peer`)
  and mounts the resulting `InProcessTransport` (`ImportedFileServer`) at
  `/mnt/peer/<alias>` inside either:
  - the canonical host namespace (`LocalEntryService::login_namespace()` +
    Root Agent's `LiveNamespace` when `--target-pid` is omitted), or
  - a single local Process's `LiveNamespace` (when `--target-pid <pid>` is
    provided).
  Because Peer A opens no reverse-export stream during `mount_peer`, Peer B
  receives zero visibility into Peer A's namespace.
- **Explicit reverse export (`/mnt/term/<name>`)**: When Peer A attaches to
  Peer B over `alan/ap/1` with an active lease, Peer A may open a dedicated
  bidirectional QUIC stream on the same authenticated connection with header:
  `export <lease_id> <name> <read-only|read-write>\n`.
  - Peer B verifies that `lease_id` is active/reattachable and owned by the
    authenticated `peer_id`, validates `<name>` as a single safe path segment,
    and parses the requested `Access` mode (`read-only` -> `Access::ReadOnly`,
    `read-write` -> `Access::ReadWrite`).
  - Peer B replies `ok\n`, wraps the stream in `ImportedFileServer::new(reader,
    send)`, and calls `RemoteAccessService::mount_reverse_export(...)`, which
    mounts the `InProcessTransport` at `/mnt/term/<name>` strictly inside that
    lease's private `LiveNamespace`.
  - Peer A runs `export_file_server(local_server, reader, send)` on its side of
    the stream (for CLI `--export <name>=<dir>[:ro|:rw]`, `local_server` is a
    bounded `HostDirFs::new(dir, HostDirAccess::ReadOnly | ReadWrite)`).

## Security & Isolation Invariants

1. **Strict directionality on `/mnt/peer/<alias>`**:
   - Mounting Peer B into Peer A never exposes Peer A's files or Processes to
     Peer B.
   - `RemoteAccessService` clones from a snapshot taken at service startup, so
     local `/mnt/peer/<alias>` mounts on Peer A are not transitively re-exported
     to incoming remote peers.
2. **Lineage-only visibility on `/mnt/term/<name>`**:
   - Reverse exports are mounted exclusively on `LeaseEntry::namespace`, which
     is a private child namespace cloned from `RemoteAccessService`'s template.
   - `/agent/root`, local clients, unrelated local Processes, and other remote
     leases on Peer B never observe `/mnt/term/<name>`.
3. **Defense-in-depth fail-closed `:ro`**:
   - On `:ro` (the default when `[:ro|:rw]` is omitted on `--export`), Peer A
     constructs `HostDirFs::new(dir, HostDirAccess::ReadOnly)` AND Peer B mounts
     `/mnt/term/<name>` with `Access::ReadOnly` in `LiveNamespace`.
   - Any write, create, truncate, or remove fails closed at both layers.
4. **Immediate cleanup on all teardown paths**:
   - **Stream close**: Peer B's `handle_reverse_export_stream` races
     `imported.closed()` against the lease/export revocation signal; as soon as
     either fires, it calls `RemoteAccessService::unmount_reverse_export` using
     a monotonic mount generation so a stale stream never unmounts a newer
     replacement mount.
   - **Lease detach**: `mark_lease_detached_if_gen` immediately unmounts all
     `/mnt/term/*` reverse exports recorded on the lease and notifies their
     export tasks to terminate.
   - **Lease expiry & peer/lease revocation**: `expire_due_leases`,
     `revoke_peer_checked`, `revoke_lease`, and `cancel_bootstrap` immediately
     unmount all `/mnt/term/*` reverse exports, signal cancellation, and
     terminate the remote Process lineage.

## Component Boundaries

- `crates/ap/src/server.rs`: `ImportedFileServer::closed(&self)` backed by
  `tokio::sync::watch` so EOF wakes listeners with zero polling.
- `crates/kernel/src/procfs.rs`: `ProcFs::live_namespace(&self, pid: Pid) ->
  Option<LiveNamespace>` for targeted Process mounts.
- `crates/service-manager/src/remote_access/reverse_export.rs`:
  `ReverseExportAccess`, `validate_export_name`, `mount_reverse_export`,
  `unmount_reverse_export`, and `clear_lease_reverse_exports`.
- `crates/os-host/src/remote_iroh/reverse_export.rs`: `export` stream handler
  on `alan/ap/1` and client-side `RemoteAttachedNamespace::export_file_server` /
  `export_dir` + `ReverseExportHandle`.
- `crates/os-host/src/local/peer_mounts.rs`: `PeerMountManager`,
  `PeerMountRecord`, `MountPeerRequest`, and `HostCommandPlane` ops
  (`mount_peer`, `unmount_peer`, `list_peer_mounts`).
- `crates/alan/src/cli/remote.rs` & `crates/alan/src/cli/attach.rs`: CLI
  subcommands and `--export` flag parsing.
