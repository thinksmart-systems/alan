# Design: App-as-FileServer and Thin `aP` Client (`alan-app-sdk`)

## Architecture Overview

Vertical apps integrate with `alan9` through two symmetric `aP` Unix domain sockets:

```text
+---------------------------+                      +------------------------------------+
| Vertical App (M3/Cadio/   |   Export (raw aP)    | `alan host serve` (child process)  |
| Slowpage)                 | <==================> |   mounts app socket at /mnt/<app>  |
|  - Arc<dyn FileServer>    |   <app>.ap.sock      |   isolated state: --app-id /       |
|  - alan-app-sdk (ONLY     |                      |     --state-dir                    |
|    depends on alan-ap)    |   Attach (aP Client) |   shared auth: global Connection   |
|  - owns child stdin pipe  | ===================> |     Service + Host Store           |
+---------------------------+   namespace.ap.sock  +------------------------------------+
```

## Detailed Design

### 1. Shared Identity, Isolated App State (`crates/os-host`, `crates/alan`)

- `SystemStorePaths::app_state(&self, app_id: &str) -> Result<SystemStorePaths>` validates `app_id` with `validate_store_segment` (1..=128 ASCII alphanumeric, `-`, or `_`) and returns `SystemStorePaths::from_root(&self.root.join("apps").join(app_id))`.
- `HostBootConfig::product_with_options(...)` accepts:
  - `state_store_override: Option<SystemStorePaths>` (from `--state-dir` or `--app-id`).
  - `definition_dir: Option<PathBuf>` (from `--definition`, snapshotted via `snapshot_agent_definition`).
  - `external_mounts: Vec<(String, InProcessTransport, Access)>` (from repeatable `--mount`).
- When `state_store_override` is set:
  - **Shared from global product stores**: `connection_store` (`global_system_store.connection_bindings()`), `packages_dir` (`global_system_store.packages()`), `secret_store` (`host_store.credentials`), and `llm_factory` (`host_store.credentials` + `host_store.managed_auth`).
  - **Isolated to app state store**: `memfs` (`state_store/services/memory/stores/default`), `agent_runtime` (`rollouts`, `checkpoints`, `cache`, `tmp`, `metadata`), `cow_runtime` (`workspaces`), `reified_mounts` (`reified-mounts`), and `projects` (`services/projects`).

### 2. External `aP` Socket Mounting (`--mount <NS_PATH>=<UNIX_SOCK>[:ro|:rw]`)

- Parsing validates:
  - `<NS_PATH>` starts with `/mnt/`, contains no `.` or `..` segments, and is not a reserved Alan OS root (`/mnt`, `/mnt/connections`, `/mnt/host-mount`, `/mnt/llm`, `/mnt/mem`, `/mnt/package`, `/mnt/route`, `/mnt/service-manager`, `/mnt/branch`).
  - `<UNIX_SOCK>` is an absolute path.
  - Access suffix `:ro` -> `Access::ReadOnly`, `:rw` -> `Access::ReadWrite`, omitted -> `Access::ReadOnly` (least privilege default).
- Before booting `AlanOsHost`, `alan host serve` connects `UnixStream::connect(&unix_sock)`, checks `peer_uid(&stream) == current_uid()`, splits the stream into `(read, write)`, wraps it in `Arc::new(alan_ap::ImportedFileServer::new(BufReader::new(read), write))`, and mounts it into `launch_context.namespace` with the requested `Access`.

### 3. `crates/app-sdk` (`alan-app-sdk`)

- **Cargo dependency contract**: Normal Alan-crate dependencies are strictly `alan-ap`.
- **`export.rs`**:
  - `serve_fileserver_unix(socket_path, server)` prepares parent dir (`0o700`), removes any stale owned socket, binds `UnixListener` (`0o600`), verifies `peer_uid == current_uid` on each connection, and spawns `alan_ap::export_file_server(server, BufReader::new(read), write)`.
  - `ExportServerHandle` cancels the accept loop, aborts active connection tasks, and unlinks the socket on `shutdown()` or `Drop`.
- **`discovery.rs`**:
  - `discover_alan_binary(explicit, bundled)` checks in order: `explicit` -> `ALAN_BIN` -> `~/.local/bin/alan` -> `PATH` -> `bundled`.
- **`ap_client.rs`**:
  - Pure `alan-ap` fid allocator (`AtomicU32` starting at 1; fid 0 is root) implementing `walk_path`, `read_file`, `write_file`, `list_dir`, `stat`, and `tail` (`ApTail`) directly over `Arc<dyn alan_ap::FileServer>`.
- **`runtime.rs`**:
  - `AlanRuntime::spawn(config)` launches `alan host serve` with piped stdin/stdout, parses the first LF-terminated JSON line (`InstanceReadyInfo`), and connects via `AlanAppClient::connect_socket(&ready.socket, "/agent/root")`.
  - `AlanRuntime::spawn_with_server(config, ns_path, server, access)` exports `server` on a short-path temp Unix socket (respecting macOS 104-byte `sun_path` limit), registers it as a `--mount`, spawns `AlanRuntime`, and owns the `ExportServerHandle`.
  - `AlanAppClient::connect_socket` connects to `namespace.ap.sock`, verifies peer UID, writes length-prefixed JSON `{"op":"attach_client"}` (`u32` big-endian length + UTF-8 bytes), and wraps the stream in `alan_ap::ImportedFileServer`.
  - `submit_text`, `submit_text_with_schema`, `submit_steer` encode `alan-input-v1\n{...}` payloads written to `<agent_path>/io/input`.
- **`events.rs`**:
  - `AppEventStream::open(client, agent_path)` tails `io/output`, `actions/events`, `requests/events`, and `machine/ui/events` over `ApClient` and yields causally ordered `AppEvent`s without depending on `alan-agent-protocol`.

### 4. `EmbeddedAlan` Disposition

- Update doc-comments in `crates/os-host/src/embed/mod.rs` and `openspec/specs/embed-alan-runtime/spec.md` to mark `EmbeddedAlan` deprecated for vertical app integration and retained strictly as an internal in-memory test harness.
