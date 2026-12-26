# Unify Quartermaster Package Model, Mandatory `mcp2fs`, and `/mnt/package` `aP` Tree (Phase 1A)

## Why

Quartermaster (`q`) currently forces every package manifest to choose one
mutually exclusive `kind` (`skill`, `mcp`, `tool`, `provider`, or
`fileserver`). In practice, nearly every tool or fileserver package also ships
documentation, which forced a bolted-on "Companion Skills" side door, four
special-case `RootBindingMode` states (`SkillsOnly`, `Mcp2fs`, `Mcp2fsCalls`,
`Active`), and kind-specific flag conflicts in `alan q enable`. Meanwhile,
direct prompt-injecting MCP tool registration still runs alongside `mcp2fs`,
`SUPPORTED_PROVIDER_PROTOCOLS` omits `gemini_generate_content` and
`decisions_native` from [ADR-0065](../../../docs/adr/0065-file-native-provider-accounts-quotas-and-routing.md),
and `/srv/package` exposes only four flat files (`catalog`, `status`, `ctl`,
`result`), forcing `apps/alan-gui` to shell out to CLI subprocesses instead of
consuming a full `aP` file tree.

## What Changes

- **Single composable `Package` model (`alan-package.toml` v2)**: Replace
  mutually exclusive `kind` declarations with composable UNIX/Plan 9 namespace
  facets inside one `Package`:
  - `[manuals]` → read-only `/man/<pkg>/...` (replaces `skill` and Companion
    Skills; bare portable `SKILL.md` and `commands/*.md` directories remain
    directly installable via edge import normalization).
  - `[[commands]]` → confined `/bin/<cmd>` `argv` executables with `--help`,
    `network_domains`, and Host Store `required_secrets` / `required_adc` refs.
  - `[[services]]` → confined, Service-Manager-supervised FileServers at
    `/srv/<id>` → `/mnt/<id>` speaking `protocol = "ap"` (including custom
    `/mnt/llm`-compatible inference or decision engines) or `protocol = "mcp"`
    (via `mcp2fs`).
  - `[[llm_drivers]]` → optional thin wire-protocol presets synchronized with
    all five built-in `ProtocolDriver`s (`openai_responses`, `openai_chat`,
    `anthropic_messages`, `gemini_generate_content`, `decisions_native`).
  - Keep deterministic read-only migration for existing v1 manifests and
    `root-bindings.json` records.
- **Mandatory `mcp2fs` projection and unpinned-runner flagging**: Retire direct
  prompt-injected MCP tool registration completely. Every imported MCP server
  mounts on demand at `/mnt/mcp/<id>/` (`read_only` for schema discovery;
  `read_write` for policy- and HITE-governed `call` writes). Flag imported MCP
  entries using floating external runners (`npx`, `uvx`, `bunx`, `pip`) with an
  explicit `unpinned_runner` risk marker in package status.
- **Unified three-state activation lifecycle**: Collapse `RootBindingMode` to
  `catalog` (zero authority), `manuals` (read-only `/man` attached), and
  `active` (explicit runtime grants: `access`, `allow_network`,
  `network_domains`, verified Host Store secrets, and per-Workstream
  `allowed_mounts`).
- **Unified `/mnt/catalog` capability index**: Project enabled package manuals,
  commands, and services into one concise on-demand index (1-line synopsis +
  `/man`, `/bin`, or `/mnt` entrypoint) with zero startup prompt schema bloat.
- **Full Plan 9 `/srv/package` (`/mnt/package`) `aP` tree**: Expand Package
  Service from four flat files to a browsable `aP` tree (`ctl`, `events`,
  `lock`, `taps/`, and `installed/<pkg>/{manifest.json,provenance.json,binding.json,status,man/...,ctl}`)
  with opaque `{credential_id, present: bool}` secret readiness so `/bin/q`,
  Agents, and Phase 1B's desktop tile consume the exact same file tree.
- **Single-authority boundary**: Keep external vertical Alan Apps (`Slowpage`,
  `M3`, `Cadio`) and peer mounts strictly outside Package Service (owned by
  Namespace / Mount surfaces).

## Capabilities

### Modified Capabilities

- `package-management-contract`: Replace mutually exclusive five-kind packaging
  and Companion Skills with one composable `Package` v2 model, three-state
  bindings, five-driver alignment, unified `/mnt/catalog` indexing, mandatory
  `mcp2fs` with `unpinned_runner` markers, and the expanded `/mnt/package` `aP`
  tree.
- `mcp2fs-and-metrics-fileserver`: Make `mcp2fs` the sole mandatory runtime
  surface for Quartermaster-managed MCP servers, retiring direct prompt-injected
  MCP tool registration and unifying `read_only` vs `read_write` access control.

## Impact

- Implements **Phase 1A** of [ADR-0074](../../../docs/adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md).
- Entry dependency for Phase 1B (`add-quartermaster-and-memory-desktop-apps`) and
  Phase 2 (`add-signed-quartermaster-remote-distribution`).
- Affects `crates/service-manager` (`src/package/`, `src/quartermaster/`,
  `src/connection/provider_packages.rs`, embedded packages under `packages/`),
  `crates/agent-engine` (MCP direct-registration retirement, unified `/man` +
  `/mnt/catalog` discovery), `crates/os-host` (`/mnt/package` and `/mnt/catalog`
  wiring), and `crates/alan` (`src/cli/q.rs` unified flags and output).
