# Design: `mcp2fs`, `/mnt/metrics`, and Per-Workstream Mount Allowlists

## Architecture

This change extends Alan's existing `kind = "fileserver"` and `aP` namespace contracts without introducing a separate `/dev` hierarchy or new package kind.

### 1. `mcp2fs` Bridge (`/mnt/mcp/<server>/`)

- Implemented as an `ActorFileServer` adapter in `crates/service-manager` wrapping an ordinary governed MCP server process.
- File layout per mounted MCP server `<server>`:
  - `README`: compact one-paragraph summary and directory index.
  - `status`: JSON health/connection state.
  - `tools/`: directory listing tool names; each `tools/<name>/schema.json` returns the tool's JSON Schema on demand.
  - `call`: write-only (or request/response) control file accepting `{"tool":"<name>","arguments":{...}}` and returning structured JSON output after passing Alan policy/HITE approval.
  - `events`: NDJSON stream of call completions and errors.
- Because schemas are read only when an agent inspects `tools/<name>/schema.json`, mounting N MCP servers adds **0 tokens** to initial Agent system prompts.

### 2. `/mnt/metrics` Telemetry FileServer

- Read-only `FileServer` hosted by `AlanOsHost` projecting live instance state:
  - `/mnt/metrics/summary.json`: aggregate tokens, cost, context utilization, active/idle workstream counts, and budget caps.
  - `/mnt/metrics/workstreams/<name>.json`: per-workstream usage, duration, status, and latest rollout metrics.
  - `/mnt/metrics/events`: live NDJSON telemetry stream suitable for `tail -f` and `Alan.app` / live `.nshpkg` dashboards.

### 3. Per-Workstream Mount Allowlists

- Workstream spawn parameters accept `allowed_mounts: Vec<String>` (defaulting to least-privilege: workspace + read-only `memfs` + `routefs` + `/mnt/metrics`).
- `alan-kernel` constructs the child's namespace with only the explicitly granted `/mnt/<service>` mounts; accessing an unmounted service returns `NotFound` at the kernel namespace boundary.

### 4. Vertex AI Catalog & Optional `/mnt/media`

- Keep `crates/llm/src/gemini_catalog.rs` dynamically discovering official `gemini-*` models while refreshing `VERTEX_BASELINE_MODEL_SLUGS` for offline/Express fallback.
- Optional `media-fileserver` (`/mnt/media`) runs as a standard `kind = "fileserver"` package on the Host, reusing the configured Vertex AI Connection profile so credentials never enter child workstreams or containers.
