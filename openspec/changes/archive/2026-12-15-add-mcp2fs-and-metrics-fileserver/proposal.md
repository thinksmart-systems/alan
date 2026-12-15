# Proposal: `mcp2fs`, `/mnt/metrics`, Per-Workstream Mount Allowlists, and Vertex AI Extension

> Start after Phase 2 archival and GUI consolidation. Use existing scoped clients. Before introducing a FileServer, identify two current production callers. Defer single-consumer projections and optional media infrastructure. Phases 3–5 are deferred.

## Why

Alan already ships Quartermaster `kind = "fileserver"` packages (`github-fileserver` at `/mnt/github`, `gdrive-fileserver` at `/mnt/gdrive`) with Host-owned OAuth, `network_domains` allowlists, and `aP` stdio transport. However:
1. Direct MCP mode can inject tool schemas directly into Agent context, causing prompt bloat and coarse-grained tool visibility as installed servers grow.
2. Live rollout, token, budget, and SLO telemetry lacks a uniform read-only `aP` file tree (`/mnt/metrics`) consumable by both agents and future live apps.
3. Child workstreams lack an explicit least-privilege `/mnt/<service>` mount allowlist at spawn time.
4. `crates/llm/src/gemini_catalog.rs` needs updated Vertex AI Gemini model baselines and an optional Host-credentialed `/mnt/media` `FileServer` path for on-demand asset generation.

## What Changes

- **Universal `mcp2fs` FileServer (`/mnt/mcp/<server>/`)**: Project an explicitly enabled Quartermaster-managed MCP server as an on-demand `aP` file tree (`README`, `status`, `events`, `tools/<tool>/schema.json`, `call`) with on-demand resources, Skills and scoped search. File and command adapters share governed calls, revocation and receipts.
- **Live `/mnt/metrics` FileServer**: Project per-instance and per-workstream token usage, cost, budget remaining, active processes, and rollout/SLO status as read-only JSON and NDJSON event streams under `/mnt/metrics`.
- **Per-Workstream Mount Allowlists**: Allow Root to declare an explicit subset of `/mnt/<service>` mounts when spawning a child workstream; unmounted services do not exist in the child's namespace.
- **Vertex AI Catalog & Optional `/mnt/media`**: Update `VERTEX_BASELINE_MODEL_SLUGS` in `crates/llm/src/gemini_catalog.rs` for current Gemini models and specify an optional `media-fileserver` (`/mnt/media`) reusing existing Host-owned Vertex AI credentials.

## Impact

Phase 6 in [ADR-0068](../../../docs/adr/0068-personal-computing-and-composable-intelligence.md).

- Affected crates: `crates/service-manager`, `crates/kernel`, `crates/agent-engine`, `crates/llm`, `crates/os-host`.
- Architectural authority: [ADR-0067](../../../docs/adr/0067-plan9-fileserver-containers-and-nsh-live-apps.md).
- Non-breaking: existing `github-fileserver`, `gdrive-fileserver`, and direct MCP tool mode remain supported during transition.
