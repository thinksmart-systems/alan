## 1. Canonical Single-Instance Endpoint & Lock (`crates/os-host`)
- [x] 1.1 Define canonical runtime directory resolution (`~/Library/Application Support/Alan/run/` on macOS, XDG runtime fallback on Linux) with `host.lock` flock acquisition and stale-socket cleanup.
- [x] 1.2 Ensure per-Workstream / per-Project Agent Processes inside one `alan9` instance strictly isolate Host Mount Grants, namespaces, and OS sandbox postures without leaking mounts to `/agent/root` or sibling Processes.
- [x] 1.3 Add integration tests verifying single-owner lock enforcement, stale-socket recovery, and zero cross-Workstream mount leakage inside one canonical instance.

## 2. Attach-First CLI, MCP, and RPC (`crates/alan`)
- [x] 2.1 Update `alan host serve` and bare `alan` to target the canonical runtime directory by default, while supporting explicit `--isolated` (and `ALAN_INSTANCE_RUNTIME_DIR`) for independent ephemeral/test instances.
- [x] 2.2 Update `alan mcp-serve` and `alan rpc` to default to attach-first against the canonical socket, returning a structured `HOST_NOT_RUNNING` error with remediation when no canonical instance is live (unless `--isolated` is explicitly requested).
- [x] 2.3 Update `alan_start` in `alan mcp-serve` to create or bind a scoped Workstream / Agent Process inside the canonical instance so concurrent Codex and Antigravity clients operate side-by-side under ADR-0071 without spawning separate hosts.
- [x] 2.4 Migrate existing multi-instance integration tests to pass `--isolated` or unique `ALAN_INSTANCE_RUNTIME_DIR` and add behavior-driven tests for concurrent external clients sharing one canonical host.

## 3. Single-Host `Alan.app` Simplification (`apps/alan-gui`)
- [x] 3.1 Simplify `apps/alan-gui/src/host_runner.rs` and desktop store from per-project `alan host serve` spawning to hosting or attaching to the single canonical `alan9` instance (net line reduction in touched files).
- [x] 3.2 Project externally delegated Workstreams (started via `alan mcp-serve`, `alan rpc`, or terminal `alan`) live into `Alan.app` with delegation status, human-only Yield triage, and ADR-0071 Takeover / Hand-back controls.
- [x] 3.3 Preserve Quit (`⌘Q`) confirmation and clean shutdown semantics: shut down the canonical host when `Alan.app` owns it, and only detach when attached to an externally owned canonical host.
- [x] 3.4 Add `apps/alan-gui` behavior-driven tests covering canonical attach vs own, external Workstream discovery, and Takeover / Hand-back.

## 4. Verification, PR Review & Archive Readiness
- [x] 4.1 Run `just openspec-check`, `just quality`, `just test`, and `apps/alan-gui` offline checks (`cargo test --offline --locked`).
- [x] 4.2 Verify live end-to-end supervision with `Alan.app` + Codex/Antigravity MCP client sharing one canonical instance and record `Operated runtime:`.
- [x] 4.3 Open PR, pass CI and `@codex review`.
- [x] 4.4 After merge, sync delta specs into `openspec/specs/{alan-os-host-lifecycle,external-control-plane,file-tree-native-alan-gui}/spec.md` and archive this change under `openspec/changes/archive/YYYY-MM-DD-consolidate-single-instance-host/`.
