# Tasks: `add-mcp2fs-and-metrics-fileserver`

> Apply the [entry conditions](proposal.md) before starting these tasks.

## 1. `mcp2fs` Bridge (`/mnt/mcp/<server>/`)
- [ ] 1.1 Implement `McpFileServer` (`ActorFileServer`) exposing `README`, `status`, `tools/<name>/schema.json`, `call`, and `events` over a governed MCP process.
- [ ] 1.2 Route `call` writes through existing Alan policy and HITE Yield approval gates without bypassing grants.
- [ ] 1.3 Wire Quartermaster MCP server projections to mount under `/mnt/mcp/<server>/` with opt-in zero-bloat discovery mode.
- [ ] 1.4 Add integration tests verifying 0 startup prompt tool-schema inflation and end-to-end tool invocation via `aP`.

## 2. `/mnt/metrics` Telemetry FileServer
- [ ] 2.1 Implement read-only `MetricsFileServer` projecting `summary.json`, `workstreams/<name>.json`, and `events` (NDJSON).
- [ ] 2.2 Mount `/mnt/metrics` in `AlanOsHost` and verify `AgentActorView::Client` read-only access over `namespace.ap.sock`.
- [ ] 2.3 Add unit and integration tests for live telemetry updates and streaming `events`.

## 3. Per-Workstream Mount Allowlists
- [ ] 3.1 Extend workstream spawn configuration and Root delegation API with explicit `allowed_mounts` filtering.
- [x] 3.2 Verify kernel isolation. Keep one projection per source and target across boot declarations. Restricted child walks return `NotFound` for omitted services and reject write-open on a read-only selection. The launch API and real workstream coverage remain in 3.1 and 3.3.
- [ ] 3.3 Add regression tests proving a child workstream cannot access `/mnt/github`, `/mnt/gdrive`, or `/mnt/mcp/*` unless explicitly mounted.

## 4. Vertex AI Catalog & Optional `/mnt/media`
- [ ] 4.1 Update `VERTEX_BASELINE_MODEL_SLUGS` in `crates/llm/src/gemini_catalog.rs` and verify discovery against supported provider fixtures.
- [ ] 4.2 Define the `media-fileserver` (`/mnt/media`) package contract reusing Host-owned Vertex AI Connection credentials.

## 5. Discovery and parity
- [ ] 5.1 Exercise scoped catalog invalidation, colliding names, traversal, pagination, inert Skill reads and stale handles with a fixture server.
- [ ] 5.2 Verify file and command parity for denial, revocation, duplicate delivery, ambiguous timeout and scrubbed receipts.
- [ ] 5.3 Verify partial telemetry and child visibility across direct, bridged and native service configurations.

## 6. Delivery

- [ ] 6.1 Run applicable platform tests, record unsupported environments, validate OpenSpec and quality, pass CI and resolve review on the final implementation commit.
- [ ] 6.2 After implementation merges, sync verified requirements to canonical specs and archive only once all obligations are met.
