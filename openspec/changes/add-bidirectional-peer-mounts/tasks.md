## 1. ADR & OpenSpec

- [x] Add M4 decisions and delivery map row to `docs/adr/0072-single-instance-host-and-alan-anywhere.md`.
- [x] Validate `openspec/changes/add-bidirectional-peer-mounts/` with `openspec validate --changes --strict`.

## 2. Core Primitives (`alan-ap`, `alan-kernel`, `alan-service-manager`)

- [x] Add `ImportedFileServer::closed(&self)` EOF notification in `crates/ap/src/server.rs`.
- [x] Add `ProcFs::live_namespace(&self, pid: Pid)` in `crates/kernel/src/procfs.rs` and `ServiceManager::live_namespace_for_pid` in `crates/service-manager/src/runtime.rs`.
- [x] Implement lease-scoped `/mnt/term/<name>` reverse-export mount/unmount and detach/expiry/revocation cleanup in `crates/service-manager/src/remote_access/`.

## 3. Iroh Transport & Host Command Plane (`alan-os-host`)

- [x] Handle `export <lease_id> <name> <read-only|read-write>\n` streams on `alan/ap/1` in `crates/os-host/src/remote_iroh/`.
- [x] Implement client-side `RemoteAttachedNamespace::export_file_server` and `export_dir` (backed by `HostDirFs`).
- [x] Implement `PeerMountManager`, `LocalRequest` / `LocalResponse` variants, and `HostCommandPlane` ops (`mount_peer`, `unmount_peer`, `list_peer_mounts`).

## 4. CLI Wiring (`alan`)

- [x] Add `alan remote mount`, `alan remote unmount`, and `alan remote mounts` subcommands in `crates/alan/src/cli/remote.rs`.
- [x] Add repeatable `--export <name>=<local-dir>[:ro|:rw]` flag to `alan attach --remote <peer>` in `crates/alan/src/cli/attach.rs`.

## 5. Verification & Gates

- [x] Add behavior-driven E2E tests in `crates/os-host/tests/remote_peer_mount_e2e.rs` covering directional `/mnt/peer/<alias>`, `:ro`/`:rw` `/mnt/term/<name>`, lineage isolation, and immediate unmount on stream close / detach / revocation.
- [x] Add CLI parsing and flow unit tests in `crates/alan/src/cli/remote.rs` and `crates/alan/src/cli/attach.rs`.
- [x] Verify `just openspec-check`, Rust 1,000-line cap, zero prod `.unwrap()`, `alan --help` 4,000-byte budget, `cargo clippy`, and `cargo test`.
