## 1. Unified Package v2 Model & 5-Driver Sync (`crates/service-manager`)
- [x] 1.1 Replace mutually exclusive `PackageExportKind` manifest parsing with composable `PackageFacets` (`manuals`, `commands`, `services`, `llm_drivers`) in `crates/service-manager/src/package/` (`schema_version = 2`), retaining deterministic edge importers for v1 `alan-package.toml`, bare `SKILL.md` / `commands/*.md` bundles, and `mcp.json`.
- [x] 1.2 Synchronize `llm_drivers` protocol validation with all five `ProtocolDriver` variants in `crates/llm` (including `gemini_generate_content` and `decisions_native`) and keep `Connection Service` as metadata owner.
- [x] 1.3 Detect floating external runners (`npx`, `uvx`, `bunx`, `pip`) during materialization and persist an explicit `unpinned_runner` risk flag on package records and status.
- [x] 1.4 Migrate first-party packages under `crates/service-manager/packages/` to `schema_version = 2` manifests.

## 2. Mandatory `mcp2fs` & Three-State Bindings (`crates/service-manager`, `crates/agent-engine`, `crates/os-host`)
- [x] 2.1 Collapse `RootBindingMode` to `Catalog`, `Manuals`, and `Active` with deterministic one-way migration for existing `root-bindings.json` records.
- [x] 2.2 Remove direct prompt-injected MCP tool registration paths and mount all enabled `protocol = "mcp"` services strictly through `mcp2fs` at `/mnt/mcp/<id>/` (`read_only` discovery vs `read_write` policy/HITE-governed `call`).
- [x] 2.3 Wire enabled package `manuals`, `commands`, and `services` into `/mnt/catalog` as a single concise capability index with zero startup prompt schema bloat.

## 3. Expanded `/mnt/package` `aP` Tree & Unified `/bin/q` CLI (`crates/service-manager`, `crates/alan`)
- [x] 3.1 Replace the 4-file flat Package Service surface with the hierarchical `PackageFs` `aP` tree (`/ctl`, `/events`, `/lock`, `/taps/`, `/installed/<pkg>/{manifest.json,provenance.json,binding.json,status,man/...,ctl}`) with opaque `{credential_id, present}` Host secret-readiness probes.
- [x] 3.2 Update `/bin/q` and `crates/alan/src/cli/q.rs` to operate uniformly across composable packages (`--manuals-only`, `--access ro|rw`, `--allow-network`, unified `q list` / `q inspect` facet summaries and risk flags).
- [x] 3.3 Add behavior-driven tests covering v2 composable packages, v1/`SKILL.md`/`mcp.json` import normalization, 5-driver validation (including `decisions_native`), mandatory `mcp2fs` `ro`/`rw` enforcement, `unpinned_runner` flagging, three-state binding migration, and `/mnt/package` `aP` walk/read/stream/commit-on-clunk behavior.

## 4. Verification, PR Review & Archive Readiness
- [ ] 4.1 Run `just openspec-check`, `just guard-host-source-boundaries`, `just lock-discipline`, `just deny`, `just quality`, and `just test`.
- [ ] 4.2 Open PR with real `Operated runtime:` evidence, pass CI and `@codex review`.
- [ ] 4.3 After merge, sync delta specs into `openspec/specs/package-management-contract/spec.md` and `openspec/specs/mcp2fs-and-metrics-fileserver/spec.md`, and archive under `openspec/changes/archive/YYYY-MM-DD-unify-quartermaster-package-model/`.
