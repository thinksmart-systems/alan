# Plan 9-Style Bidirectional Peer Mounts (M4)

## Why

[ADR-0028 D12](../../../docs/adr/0028-remote-attachment-model.md#d12-imported-trees-are-ordinary-mounts)
specifies that remote exported trees mount as ordinary file servers under
`/mnt/peer/<remote-id>` and that reverse sharing requires an explicit export and
mount. After M2 (`add-iroh-remote-ap-access`) ships zero-account Iroh QUIC `aP`
attachment, users working across two machines (for example, a MacBook and a
Linux workstation or office Mac) need two complementary file-native capabilities:

1. **Directional peer import (`/mnt/peer/<alias>`)**: Mount a paired peer's
   exported `aP` namespace tree into a local canonical host or targeted Process
   namespace without exposing the local namespace back to the peer.
2. **Explicit, revocable reverse export (`/mnt/term/<name>`)**: When attaching
   remotely to a peer (`alan attach --remote <peer>`), explicitly project a
   bounded local directory (`--export <name>=<local-dir>[:ro|:rw]`) into that
   remote lease's private namespace at `/mnt/term/<name>`, with fail-closed
   read-only enforcement and immediate cleanup on stream close, lease detach or
   expiry, or peer revocation.

## What Changes

- Add `ImportedFileServer::closed()` in `crates/ap` so reverse-exported `aP`
  streams notify their owner immediately on EOF without polling.
- Add `ProcFs::live_namespace(pid)` in `crates/kernel` and
  `ServiceManager::live_namespace_for_pid(pid)` in `crates/service-manager` so
  directional peer mounts can target either the canonical host namespace or a
  specific local Process (`--target-pid`).
- Extend `RemoteAccessService` (`crates/service-manager/src/remote_access/`)
  with lease-scoped `/mnt/term/<name>` reverse-export mounting and automatic
  unmount on stream close, lease detach, lease expiry, or peer/lease revocation.
- Extend the Iroh `alan/ap/1` transport (`crates/os-host/src/remote_iroh/`) with:
  - Server-side `export <lease_id> <name> <read-only|read-write>\n` stream
    handling mounting the client-served `FileServer` at `/mnt/term/<name>`
    strictly inside the verified lease's `LiveNamespace`.
  - Client-side `RemoteAttachedNamespace::export_file_server` / `export_dir`
    backed by `HostDirFs` with explicit read-only or read-write access.
  - `PeerMountManager` on `AlanOsHost` + `HostCommandPlane` ops (`mount_peer`,
    `unmount_peer`, `list_peer_mounts`).
- Extend CLI (`crates/alan/src/cli/remote.rs`, `crates/alan/src/cli/attach.rs`):
  - `alan remote mount <peer> [--as <name>] [--target-pid <pid>] [--relay <URL>]`
  - `alan remote unmount <name> [--target-pid <pid>]`
  - `alan remote mounts`
  - `alan attach --remote <peer> --export <name>=<local-dir>[:ro|:rw]` (repeatable).
- Add cross-platform behavior-driven E2E tests in
  `crates/os-host/tests/remote_peer_mount_e2e.rs` and CLI unit tests.

## Capabilities

### Modified Capabilities

- `remote-access-service`: Add normative requirements for directional
  `/mnt/peer/<alias>` host/process mounts and explicit, lease-scoped, revocable
  `/mnt/term/<name>` reverse exports over `alan/ap/1`.

## Impact

- Implements **M4** of [ADR-0072](../../../docs/adr/0072-single-instance-host-and-alan-anywhere.md).
- Depends on M1 (`consolidate-single-instance-host`) and M2
  (`add-iroh-remote-ap-access`).
- Affects `crates/ap`, `crates/kernel`, `crates/service-manager`,
  `crates/os-host`, and `crates/alan`.
- Preserves full cross-platform support for macOS arm64 and Linux x86_64.
