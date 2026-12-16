# Design: Cross-Platform MicroVM `ExecutionArena`

## Trust Boundary

| Plane | Components | Credentials & Network |
| --- | --- | --- |
| **Trusted Host** | `alan9 Kernel`, `Agent Execution Engine`, Policy/Budget, Rollout/Checkpoint, `memfs`, `routefs`, `Connection Service`, `githubfs`/`gdrivefs`/`mcp2fs` | Holds OAuth/API secrets and explicit `network_domains` egress |
| **Untrusted guest** | `bash`, compilers, test runners, package managers, untrusted scripts, optional third-party agent binaries | Zero host credentials and no direct network access. Receives only CoW `/workspace`, optional read-only dependency cache, and scoped `/mnt/*` via `aP` |

## Execution order

First exercise one offline Rust task in an Apple microVM using a sanitized CoW copy.
Verify guest execution and refusal on an unavailable runtime before connecting services.
Use the existing Host workspace and command owners. A failed launch never retries
the command in a less isolated environment.

Then connect scoped services, report actual execution to clients and exercise the Linux
paths. Introduce a shared backend only for behavior needed at two existing production
call sites. Keep native execution on its existing path until then.

Resolve the effective minimum from Host policy, workload risk and explicit request. Select within those constraints. Trusted work can run in the native OS sandbox. Rootless OCI shares the kernel. Require a microVM for untrusted builds and third-party agents. A CoW workspace protects original bytes, independent of execution isolation and service grants. Verify actual backend and enforcement before admitting work, including on recovery. Fail closed on a missing requirement. The existing path guard and any explicit Host-account posture remain subject to `os-sandbox-enforcement`. Neither satisfies a request for VM isolation. Treat backend names, versions and flags below as candidates until demonstrated on the target platform.

The Host owns preparation, execution and teardown. Report the effective isolation separately from workspace mode and service grants in the read-only `/proc/<pid>/isolation` file. Keep the existing `status` lifecycle bytes unchanged. The runner supplies the latest completed shell command’s report for the command Process and its calling Process. The Kernel keeps opaque bytes only. TUI Status and Inspector Context read the same file for the selected Agent. A refusal or an interrupted attempt supplies no new execution evidence.

## `aP over vsock` + `alan-guest-mount`

1. Before starting the arena, `AlanOsHost` binds service access to that workstream's narrowed `Namespace` (enforcing Phase 6 mount allowlists and `AgentActorView` write boundaries).
2. **macOS (`AppleContainerBackend`)**: launch with networking disabled and only the scoped workspace and optional vetted cache. The Apple CLI publishes a guest listener to the Host. The guest helper listens at `/run/alan/ap.sock` and the Host connects to the private published socket. The guest sends aP requests over the connected stream and the Host serves the scoped tree. Never publish the Host login socket.
3. **Linux (`LibkrunBackend` / `RootlessOciBackend`)**: exposes `<scoped_ap.sock>` over `AF_VSOCK` or rootless bind-mount at `/run/alan/ap.sock` with `--network none`.
4. **Guest FUSE (`alan-guest-mount`)**: runs inside Linux. Project only authorized `/mnt/*` services and the scoped `/agent/self` view. The macOS Host does not require macFUSE. The Linux-only helper depends on `alan-ap` alone among Alan crates. It accepts a single connection before running the workload, mounts the two views, drops capabilities and sets no-new-privileges. Refuse the workload if setup fails. Limit the initial POSIX projection to directories and regular files. Never open a clone or stream as a side effect of listing files.

The Apple, KVM and OCI paths export only a child's explicitly delegated `/mnt/metrics` and `/mnt/github`, narrowed to read-only, and `/agent/self/pid`. The Host checks the source grant and the child's pinned namespace generation on each request. A mount change invalidates the attachment, including open files. Start a fresh Workstream to change scope. Root commands and children without these grants keep the socket-free offline path.

To qualify the scoped path, build `alan-guest-mount` for `aarch64-unknown-linux-musl`, then set `ALAN_GUEST_MOUNT` to the absolute path of that trusted binary **when compiling the Host**. The Host embeds it. A scoped run without the embedded entrypoint is refused. Run the ignored `apple_guest_runs_alan_ap_tests_offline_in_a_private_clone` test both with and without that build input. The independent `guest_mount` hardware test takes the same binary via `ALAN_TEST_GUEST_MOUNT` at test time.

## Linux KVM

The first Linux execution uses a separate libkrun process in a rootless user, mount and network namespace. Disable libkrun's implicit vsock device to prevent socket impersonation. No virtual NIC is configured. The VMM receives only the prepared private root. Its fixed BusyBox entrypoint remounts dependencies read-only and drops capabilities through the static guest helper before running the command. The command text stays in the guest root, outside the VMM launch arguments. An unavailable backend or missing guest support is a refusal.

For delegated services, the Host binds a private Unix socket outside the guest root and maps a single vsock port (9100) with all socket impersonation flags off. The static guest entrypoint connects before starting the shell. Accept just the VMM process, then close the listener. The same aP loop used by Apple checks live grants and the child namespace generation before and after every request. Without service grants, leave vsock disabled. Never expose the Host login socket or an entire service namespace.

Build the Host with absolute paths to the trusted static `ALAN_GUEST_BUSYBOX` and `ALAN_GUEST_MOUNT` for the guest architecture. This minimal guest runs shell tasks. Its toolchain key is the BusyBox SHA-256. The Host needs Python 3 with ctypes, unshare, libkrun 1.19.8 and libkrunfw 5.6.4, access to KVM as an unprivileged user, and a reflink-capable System Store. The Linux Guest workflow exercises a real Workstream and operator promotion on Btrfs. Cross-compilation alone never qualifies a backend.

## Linux rootless OCI

Request `isolation: "oci"` explicitly for an offline Linux shell when sharing the kernel is acceptable. This tier sits between `sandbox` and `microvm`. A stronger inherited minimum wins, even without KVM. No automatic fallback. The same embedded static binaries, unprivileged user, CoW storage and input rules apply. Install `/usr/bin/crun` with seccomp support and util-linux `unshare`. Scoped checks also require access to `/dev/fuse` and user-namespace FUSE mounts.

The outer user namespace maps just the caller. A private PID namespace ties crun and all descendants to the launcher. crun isolates mounts, processes, networking, IPC and hostname. The seccomp allowlist admits Unix sockets only (domain 1), excludes namespace flags on clone (mask 0x7e020000), and returns ENOSYS for clone3. The trusted entrypoint checks enforcement and drops capabilities before the workload. Only scoped calls bind a fresh socket directory and FUSE device. The Host connects once as on Apple. No Host login socket, live cache or network interface is delegated.

## Explicit promotion

Use a Workstream with `write_mode: "cow_workspace"` and a delegated writable project. A command may print a candidate text file on stdout. Review it and use the existing `edit_file` on the Workstream clone to stage the intended edit. Neither stdout nor the disposable guest tree is executable Host input. Completion prepares the usual Workstream handoff.

For native review, inspect the patch and its referenced delivery manifest (including all paths and modes) under the System Store rollout directory's `cow-evidence/`. With `ALAN_INSTANCE_RUNTIME_DIR` selecting that live Host, use `alan host mount promote <workspace_ref> --reviewed-patch <patch_evidence_ref>` only after approving the complete change. The reference is the exact `evidence://patches/…` URI. The Host resolves it against the current prepared handoff, never a caller-provided file path. A failed or interrupted operation requires inspection before another decision.

## Per-Project Dependency Cache Volumes

The native operator may provision a flat directory at `System Store/services/guest-deps/<tier>/<image-digest>/<device>-<inode>-<path-hash>/`. Use the effective tier (microvm or oci) and the pinned image SHA-256 without its prefix, decimal device and inode from the approved project directory, and lowercase SHA-256 of the canonical path bytes without a trailing newline. CoW Workstreams use the live source project. Neither a command nor a package can select a Host path. An absent directory gives an empty `/deps`.

Place only reviewed, credential-free `.crate`, `.tgz` and `.whl` files there. Finish provisioning before launch. The operator reviews archive contents. The Host checks file types, rejects links, hidden files and unrelated entries, and copies regular file bytes into a private snapshot. It never unpacks an archive or mounts the original directory. Only the guest sees the snapshot at read-only `/deps`. No credentials, registry configuration or ambient caches are imported.

In the guest, unpack local crates and use Cargo offline, install local tarballs with pnpm offline or install a wheel with pip using `/deps` as the offline source. Cargo home, the pnpm store and the pip cache use separate subdirectories of the disposable `/workspace/.cache`. The Rust image includes Cargo. Supply any additional runtime in reviewed archives and run it inside the guest. A new run gets fresh writable directories. Review output separately through the Host.
