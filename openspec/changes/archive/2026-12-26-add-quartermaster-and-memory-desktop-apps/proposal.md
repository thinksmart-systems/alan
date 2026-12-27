# First-Class `Quartermaster` and `Memory` Desktop Apps and Lean `Settings` (Phase 1B)

## Why

In `Alan.app`, `Settings → EXTENSIONS` currently mixes four mismatched concerns:
it splits Quartermaster across `MCP Servers` and a minimal read-only `Skills &
Packages` tab, shells out via CLI subprocess wrappers (`cli_bridge.rs`) instead
of speaking `aP` to `/srv/package`, offers no GUI workflow for installing
non-MCP packages, reading manuals, inspecting mount paths, or configuring Host
Store secrets, and misclassifies `Memory` (personal/system data at `/mnt/mem`)
and `Integrations` (outbound external-client bridging for Codex, Antigravity,
and CLI symlinks) as extensions.

A package manager is an operational workbench, not a low-frequency preference
pane. With Phase 1A (`unify-quartermaster-package-model`) providing one
composable `Package` model and a full `/mnt/package` `aP` file tree,
`Quartermaster` and `Memory` should live as first-class Desktop Tiles on
`Alan.app`'s continuous `rio`-style desktop while `Settings` drops the
`EXTENSIONS` group completely.

## What Changes

- **First-class `Quartermaster` Desktop Tile (`Target::Quartermaster`, tag
  `/mnt/package`)**: Peer to `Namespace` and `Agents Monitor`, reachable from
  Dock, Quick Open (`⌘K`), and app menu, speaking pure `aP` directly to
  `/mnt/package` and subscribing to `/mnt/package/events`:
  - **Installed**: One unified package list filterable by contributed facets
    (`Man`, `CLI`, `FS`, `MCP Bridge`, `LLM Driver`) and binding/risk badges
    (including `unpinned_runner`).
  - **Inspector**: Built-in reader for `/mnt/package/installed/<pkg>/man/...`
    manuals and CLI `--help`, revision/provenance/active-lease details, and a
    one-click action that opens the package's live `/mnt/<id>` tree in an
    adjacent `Namespace` tile.
  - **Grants & Secrets**: Explicit controls for `Catalog` / `Manuals` /
    `Active`, `ReadOnly` / `ReadWrite`, `network_domains` inspection/approval,
    and Host Store secret readiness/configuration (closing the `alan q
    set-secret` GUI gap while keeping secrets strictly behind the Host adapter).
  - **Install / Import**: Unified local-directory, `SKILL.md` bundle, and
    `mcp.json` import workflow routed through `/mnt/package/ctl` with a
    pre-install summary of contributed facets and requested capabilities.
- **First-class `Memory` Desktop Tile (`Target::Memory`, tag `/mnt/mem`)**:
  Promoted out of `Settings` into a peer personal-data tile over `/mnt/mem`
  retaining domain filters (`all`, `default`, `personal`, `continuity`) and
  BM25/CJK search.
- **Lean `Settings` and duplication retirement**:
  - Remove `Settings → EXTENSIONS` completely (retiring `settings/mcp.rs`,
    `settings/skills.rs`, and `settings/memory.rs` from Settings).
  - Rename `Integrations` → `External Clients` and move it into the `System`
    group alongside `General`, `Workstation`, `Remote`, and `Companion`.
  - Retire `apps/alan-gui`'s `cli_bridge.rs` package-management CLI subprocess
    helpers (`list_packages_sync`, `enable_package_sync`,
    `disable_package_sync`, `uninstall_package_sync`, `install_mcp_json_sync`)
    in favor of direct `/mnt/package` `aP` operations.
- **Channel A semantic controls (`nsh-ui-sdk`)**: Retire `alan.settings.mcp` /
  `alan.settings.skills` / `alan.settings.memory` and expose confirmation-gated
  `alan.quartermaster.*` and `alan.memory.*` semantic controls.

## Capabilities

### Modified Capabilities

- `alan-gui-pro-workbench`: Promote `Quartermaster` (`/mnt/package`) and
  `Memory` (`/mnt/mem`) to first-class Desktop Tiles discoverable via Quick Open
  and Dock, remove `Settings → EXTENSIONS`, move renamed `External Clients`
  under `System`, and align Channel A `nsh-agent/0.3` control identifiers.
- `file-tree-native-alan-gui`: Require `Quartermaster` and `Memory` tiles to
  project strictly over `aP` (`/mnt/package` and `/mnt/mem`) and retire
  `cli_bridge.rs` package-management subprocesses while keeping secret input on
  the Host credential adapter.

## Impact

- Implements **Phase 1B** of [ADR-0074](../../../docs/adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md).
- Entry dependency: depends on Phase 1A (`unify-quartermaster-package-model`)
  for the composable `Package` v2 model, three-state bindings, and the expanded
  `/mnt/package` `aP` tree.
- Affects `apps/alan-gui` (`src/desktop/`, `src/settings/`, `src/state/`,
  `src/agent_bridge.rs`, `src/cli_bridge.rs`, `src/store_cli.rs`, plus new
  focused `src/quartermaster/` and `src/memory/` tile modules respecting the
  1,000-line Rust source cap).
