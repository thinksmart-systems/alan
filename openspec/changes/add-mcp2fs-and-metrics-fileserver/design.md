# Design: `mcp2fs`, `/mnt/metrics`, and Per-Workstream Mount Allowlists

## Architecture

This change extends Alan's existing `kind = "fileserver"` and `aP` namespace contracts without introducing a separate `/dev` hierarchy or new package kind.

### 1. `mcp2fs` Bridge (`/mnt/mcp/<server>/`)

- Implemented as an `ActorFileServer` adapter in `crates/service-manager` wrapping an ordinary governed MCP server process.
- File layout per mounted MCP server `<server>`:
  - `README`: compact one-paragraph summary and directory index.
  - `status`: JSON health/connection state.
  - `tools/`: directory listing tool names. Each `tools/<name>/schema.json` returns the tool's JSON Schema on demand.
  - `call` accepts a bounded request with tool identity, schema revision, arguments and effect ID. Commit once on clunk. Correlate structured results and redacted receipts to the request and caller.
  - `events`: NDJSON stream of call completions and errors.
- Because schemas are read only when an agent inspects `tools/<name>/schema.json`, mounting servers injects no tool schemas into the initial prompt.

### 2. `/mnt/metrics` Telemetry FileServer

- Read-only `FileServer` hosted by `AlanOsHost` projecting live instance state:
  - `/mnt/metrics/summary.json`: aggregate tokens, cost, context utilization, active/idle workstream counts, and budget caps.
  - `/mnt/metrics/workstreams/<name>.json`: per-workstream usage, duration, status, and latest rollout metrics.
  - `/mnt/metrics/events`: live NDJSON telemetry stream suitable for `tail -f` and `Alan.app` / live `.nshpkg` dashboards.

### 3. Per-Workstream Mount Allowlists

- Workstream spawn parameters accept `allowed_mounts: Vec<String>` intersected with the caller’s delegable authority and child policy. Preserve mandatory runtime bindings and omit optional services unless explicitly delegated.
- `alan-kernel` constructs the child's namespace with only the explicitly granted `/mnt/<service>` mounts; accessing an unmounted service returns `NotFound` at the kernel namespace boundary.

Boot units can project `/mnt` read-only and then project an individual service
with its authorized access. The last declaration for the same source mount
and target replaces its earlier copy. Preserve separate union contributors,
aliases and narrower descendant access. An implicit duplicate must never
supply a second route to an omitted or narrowed service.

### 4. Vertex AI Catalog & Optional `/mnt/media`

- Keep `crates/llm/src/gemini_catalog.rs` dynamically discovering official `gemini-*` models while refreshing `VERTEX_BASELINE_MODEL_SLUGS` for offline/Express fallback.
- Optional `media-fileserver` (`/mnt/media`) runs as a standard `kind = "fileserver"` package on the Host, reusing the configured Vertex AI Connection profile so credentials never enter child workstreams or containers.

### 5. Discovery and execution

[OpenAI mcpfs](https://github.com/openai/mcpfs) separates a common virtual tree from FUSE and virtiofs adapters. Reuse the discovery pattern with Alan's own aP transport. Keep native domain trees such as `/mnt/github` independent. The outward `alan mcp-serve` control plane remains a separate direction.

Index visible `resources/`, `skills/` and tools on demand. Scope search, pagination, caches and negative results by server identity, connection, grant revision and catalog generation. Encode names reversibly, disambiguate collisions and reject traversal. Refresh after server change, reconnect or expiry. Treat descriptions and Skill content as untrusted data. Exposing a Skill never installs or activates it.

Optional `/bin` adapters use the identical call path. A read-only mount cannot by itself authorize running a command. Validate current visibility, schema, limits and approval before dispatch. Preserve durable effect identity on timeout and reconcile with the owner. Direct mode remains an explicit alternative without duplicate exposure.

## Child service selection

Use `spawn_subagent.allowed_mounts` on input and
`SpawnSpec.runtime_overrides.allowed_mounts` at the Process boundary.
An omitted list serializes as before. Accept up to 16 distinct exact
`/mnt/<service>` or `/mnt/mcp/<server>` paths. Reject aliases, reserved
runtime names, globs and overlaps with requested Host Mounts. Project
directories continue to require explicit Host grants. A syntactically valid
name proves no authority. The parent must have the exact mount, the child
must be allowed the requested access and the service owner must identify
the backing as a live delegable service before launch.
