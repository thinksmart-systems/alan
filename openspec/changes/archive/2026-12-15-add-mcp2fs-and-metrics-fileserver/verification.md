# Phase 6 Delivery Verification (`add-mcp2fs-and-metrics-fileserver`)

Operated runtime: macOS arm64 (local Cargo offline unit/integration tests with `MockLlmProvider`, stdio/HTTP fixture MCP & `aP` fileservers, `clippy -D warnings`, `rustfmt`, `just quality`, `just openspec-check`, `scripts/test-governance-scripts.sh`, and static Rust/host-boundary ratchets) + GitHub Actions (`ubuntu-latest` + `macos-latest` full CI, Miri, CodeQL, Cargo Audit/Deny across all six merged PRs; no live external GitHub/Google Drive/Vertex AI/MCP services or paid LLM spend).

## Delivery Summary

All Phase 6 tasks (1.1–5.3) landed on `main` across six reviewed and CI-verified PRs:

| PR | Merged SHA | Tasks | Scope |
| --- | --- | --- | --- |
| `#1350` | `d3963dfd` | 3.2 | Kernel single-projection isolation per source mount and destination across boot declarations; restricted child walks return `NotFound` for omitted services and reject write-open on read-only selections. |
| `#1352` | `fd070e36` | 3.1, 3.3 | Per-workstream `allowed_mounts` delegation in `SpawnRuntimeOverrides`, `spawn_subagent`, `build_child_namespace_plan`, `FileserverManager::owns_mount`, and `AgentRuntimeService::prepare_agent` (enforced even on raw `/proc/clone`), plus E2E regression tests proving omitted `/mnt/github`, `/mnt/gdrive`, and `/mnt/mcp/*` return `NotFound` with zero RO→RW escalation. |
| `#1353` | `6e9eed55` | 4.1, 4.2 | Refreshed `GEMINI_DEFAULT_MODEL` (`gemini-3.8-flash`) and `VERTEX_BASELINE_MODEL_SLUGS`, aligned `supports_minimal_level` across catalog and request thinking-level encoding, wired `connection_profile.rs` to `GEMINI_DEFAULT_MODEL`, and defined the opt-in `media-fileserver` (`/mnt/media`) package contract reusing ADR-0051 Host-owned Vertex AI credentials without shipping a speculative single-consumer package. |
| `#1355` | `1e553821` | 1.3, 5.1 | Read-only `mcp2fs` discovery (`McpFileServer` exposing `README`, `status`, `tools/<name>/{schema.json,metadata.json}`, `resources/<key>/{metadata.json,body}`, `skills/<key>/SKILL.md`), opt-in Quartermaster `alan q enable <pkg> --mcp2fs` projection with zero startup prompt schema bloat, per-principal/process isolated sessions, reversible collision-safe naming, traversal rejection, generation-scoped handle invalidation, and inert Skill reads. |
| `#1357` | `5ace0e76` | 1.1, 1.2, 1.4, 5.2 | Governed `/mnt/mcp/<server>/call` and NDJSON `events` streaming, durable effect reservation before dispatch, offline schema validation, HITE Yield approval & tool budget mediation, `alan ns mcp-call` CLI parity sharing the exact `aP` effect path, and fixture tests covering denial, revocation, duplicate delivery, ambiguous timeout, and scrubbed receipts. |
| `#1356` | `a458e54e` | 2.1, 2.2, 2.3, 5.3 | Read-only `MetricsFileServer` at `/mnt/metrics` (`summary.json`, `workstreams/<name>.json`, epoch-stable rotating NDJSON `events`), per-Boot/family/self-only child visibility isolation, explicit `null` + `partial: true` reporting for missing/overflowing measurements, `Hub::owns` validation, and two production readers (`alan ns metrics` CLI and TUI `/doctor` live telemetry). |

Canonical requirements are synced to `openspec/specs/mcp2fs-and-metrics-fileserver/spec.md` and the Phase 6 row in `docs/adr/0068-personal-computing-and-composable-intelligence.md` is marked archived.

## Checked

- Every implementation PR (`#1350`, `#1352`, `#1353`, `#1355`, `#1356`, `#1357`) passed full GitHub Actions CI (`ubuntu-latest` + `macos-latest` Test Suite, Rust Quality, Repository checks, Repository Quality Gate, Self-Eval Profile Gate, Autonomy, Build Release, OpenSpec Current Surfaces, CodeQL, Cargo Audit, Cargo Deny, and Miri where applicable) and `@codex review` (`no major issues`, all review threads resolved) on its final commit before squash merge.
- On this archive branch (`docs/archive-phase6-mcp2fs-metrics`):
  - `just openspec-check`: `test-openspec-current-surfaces.sh`, `check-openspec-current-surfaces.sh`, `openspec validate --all`, and `openspec validate --changes --strict` all passed.
  - `bash scripts/test-governance-scripts.sh`: passed.

## Unchecked & Residual Risk

- **Unchecked**: Live third-party remote MCP servers, live GitHub/Google Drive API calls, live Google Cloud Vertex AI account/region discovery, paid LLM provider turns, and interactive macOS GUI click-through were not exercised during Phase 6 CI or archival.
- **Residual risk**:
  - `media-fileserver` (`/mnt/media`) is specified as a contract only (Task 4.2); no runtime media generation package is shipped until multiple production callers justify it per `AGENTS.md`.
  - Vertex AI baseline model availability (`gemini-3.8-flash`, `gemini-4-argon`, etc.) remains subject to caller account/region access; existing configured model slugs are preserved unchanged.
