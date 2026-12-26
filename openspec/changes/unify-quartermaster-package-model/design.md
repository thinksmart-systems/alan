# Design: Unify Quartermaster Package Model, Mandatory `mcp2fs`, and `/mnt/package` `aP` Tree (Phase 1A)

## Context

[ADR-0074](../../../docs/adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md)
amends Quartermaster (`q`) to match Alan's UNIX and Plan 9 kernel invariants.
Today `crates/service-manager/src/package/` partitions packages by a single
`PackageExportKind` (`Skill | Mcp | Tool | Provider | Fileserver`), bolts
`exports` onto non-skill packages as Companion Skills, maintains four
`RootBindingMode` variants (`SkillsOnly | Mcp2fs | Mcp2fsCalls | Active`), and
serves only four flat files at `/mnt/package` (`catalog`, `status`, `ctl`,
`result`). Meanwhile `crates/agent-engine` still supports direct prompt-injected
MCP tool registration alongside `mcp2fs`, and
`crates/service-manager/src/package/manifest.rs` omits `gemini_generate_content`
and `decisions_native` from its allowed provider protocols.

## Goals / Non-Goals

**Goals:**
- Replace mutually exclusive `kind` manifests with composable v2 facets
  (`manuals`, `commands`, `services`, `llm_drivers`) while preserving
  deterministic loading of existing v1 manifests, bare `SKILL.md` directories,
  and `mcp.json` imports.
- Retire direct prompt-injected MCP tool registration so every imported MCP
  server runs exclusively through `mcp2fs` at `/mnt/mcp/<id>/`.
- Unify binding state into `catalog`, `manuals`, and `active` with automatic
  migration of existing `root-bindings.json` records.
- Synchronize `llm_drivers` validation with all five built-in `ProtocolDriver`s
  from [ADR-0065](../../../docs/adr/0065-file-native-provider-accounts-quotas-and-routing.md),
  including `decisions_native`.
- Serve the structured `/mnt/package` `aP` tree (including streaming `events`
  and directly readable `installed/<pkg>/man/...` trees) so Phase 1B's desktop
  app and `/bin/q` share one pure `aP` surface.
- Flag unpinned external runners (`npx`, `uvx`, `bunx`, `pip`) honestly in
  package status.

**Non-Goals:**
- No remote network fetching, Git Taps, TUF signature verification, or
  Permission-Diff upgrade UI yet (owned by Phase 2
  `add-signed-quartermaster-remote-distribution`; Phase 1A exposes empty/local
  `lock` and `taps/` placeholders so the `/mnt/package` tree shape is stable).
- No `Alan.app` Desktop Tile UI work in this change (owned by Phase 1B
  `add-quartermaster-and-memory-desktop-apps`).
- No inclusion of external vertical Alan Apps (`Slowpage`, `M3`, `Cadio`) or
  peer mounts inside Package Service.
- No view schema for `.nshpkg` Live Apps while ADR-0068 Phase 8 remains paused.

## Decisions

### 1. Composable Manifest v2 Schema and Legacy Importers
- `alan-package.toml` with `schema_version = 2` omits `kind` and declares any
  non-empty subset of:
  - `[manuals]` (paths or explicit manual entries projected read-only under
    `/man/<pkg>/...`),
  - `[[commands]]` (`name`, `description`, `entrypoint`, `arguments = "argv"`,
    `capability`, `timeout_secs`, `allow_network`, `network_domains`,
    `required_secrets`, `required_adc`),
  - `[[services]]` (`id`, `description`, `protocol = "ap" | "mcp"`, `transport`,
    `allow_network`, `network_domains`, `required_secrets`, `timeout_secs`,
    `max_message_bytes`),
  - `[[llm_drivers]]` (`provider_id`, `protocol` validated against
    `ProtocolDriver::from_name` covering all five drivers including
    `decisions_native`, `display_name`, `default_base_url`, `default_model`,
    `models`, `auth_mode`, `api_key_header`, `default_headers`).
- **Backwards-compatible edge importers**:
  - `schema_version = 1` manifests with `kind = ...` parse into the exact same
    normalized in-memory `PackageFacets` representation at materialization time.
  - A bare directory with root `SKILL.md` or multi-skill community layout
    (`skills/*/SKILL.md`, `commands/*.md`, shared `references/`/`playbooks/`)
    materializes into a `manuals`-only `Package` without mutating the source.
  - `mcp.json` import normalizes each server entry into a `services` facet with
    `protocol = "mcp"` and detects floating external runners (`npx`, `uvx`,
    `bunx`, `pip`) to record an explicit `unpinned_runner` risk flag on the
    materialized revision.
- First-party packages under `crates/service-manager/packages/` migrate cleanly
  to `schema_version = 2` so the repository dogfoods the unified schema.

### 2. Mandatory `mcp2fs` and Unified Three-State Bindings
- Delete direct prompt-injected MCP tool registration paths in
  `crates/agent-engine` and `crates/service-manager`.
- Every enabled `protocol = "mcp"` service mounts via `mcp2fs` at
  `/mnt/mcp/<id>/`:
  - `access = read_only`: allows `README`, `status`, `events`, and
    `tools/<name>/schema.json`; rejects `call` writes fail-closed with
    `ErrorCode::NoAccess`.
  - `access = read_write`: additionally permits `call` writes, evaluated through
    Alan's unified action policy, effect correlation, and HITE Yield gate.
- `RootBindingMode` simplifies to three states:
  - `Catalog` (unbound / stored only — zero authority),
  - `Manuals` (read-only `/man/<pkg>` projected and indexed; zero runtime),
  - `Active` (projects `/man`, `/bin`, `/srv` → `/mnt`, and `/mnt/llm/drivers`
    according to explicit grants: `access`, `allow_network`, `host_grant_ids`).
- One-way migration on opening `root-bindings.json`:
  - `skills_only` → `manuals`
  - `mcp2fs` → `active` with `access = read_only`
  - `mcp2fs_calls` → `active` with `access = read_write`
  - `active` → `active` (for legacy MCP packages previously bound as `active`,
    default conservatively to `access = read_only` unless explicitly upgraded,
    preserving least privilege).

### 3. Expanded `/mnt/package` `aP` Tree and Secret Non-Disclosure
- Replace `FlatServiceFs` in `crates/service-manager/src/package.rs` with a
  dedicated hierarchical `PackageFs` implementing `alan_ap::FileServer`:
  - `/ctl` (RW commit-on-clunk global commands; retains bounded request-id
    result reporting so existing `/bin/q` invocations remain deterministic),
  - `/events` (`FileKind::Stream` NDJSON emitting `installed`, `upgraded`,
    `uninstalled`, `binding_changed`, `service_status_changed`),
  - `/lock` (RO JSON lock view of installed package revisions and digests),
  - `/taps/` (RO directory; empty until Phase 2 populates signed taps),
  - `/installed/<pkg>/{manifest.json,provenance.json,binding.json,status,ctl}`
    plus read-only `/installed/<pkg>/man/...` backed directly by the package's
    immutable revision content tree.
- Secret readiness check injects a read-only `CredentialProbe` callback from
  the Host boundary returning only `bool` per declared `credential_id` so
  `/installed/<pkg>/status` surfaces `{credential_id, present}` without ever
  holding or exposing secret material.

### 4. Unified `/mnt/catalog` Capability Index
- Extend `/mnt/catalog` (ADR-0073) so enabled packages contribute compact
  entries listing `{package_id, synopsis, manuals: ["/man/..."], commands: ["/bin/..."], services: ["/mnt/..."]}`.
- Agent capability assembly reads manuals on demand from `/man/<pkg>` (or
  `/lib/pkg/<pkg>` alias during migration) rather than injecting full tool
  schemas at boot.

## Risks / Trade-Offs

- **Existing CLI flags and scripts**: Operators using `alan q enable <id> --mcp2fs`
  or `--skills-only` need clear migration behavior. Mitigation: accept
  `--manuals-only` (aliasing legacy `--skills-only` with a deprecation note),
  replace `--mcp2fs` / `--allow-calls` with uniform `--access ro|rw` on any
  service-providing package, and document the change clearly in CLI help.
- **Legacy MCP packages previously expecting direct tool calls**: Switching to
  mandatory `mcp2fs` removes automatic prompt schema injection. Mitigation:
  `/mnt/catalog` immediately advertises `/mnt/mcp/<id>` and its `README`, and
  existing `mcp2fs` integration tests verify on-demand discovery and gated
  `call` execution.
