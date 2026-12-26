# Design: First-Class `Quartermaster` and `Memory` Desktop Apps and Lean `Settings` (Phase 1B)

## Context

`Alan.app` (`apps/alan-gui`) is a pure-`aP` `nsh` continuous `rio`-style desktop
workbench ([ADR-0064](../../../docs/adr/0064-file-tree-native-alan-gui-direction.md),
[ADR-0067](../../../docs/adr/0067-plan9-fileserver-containers-and-nsh-live-apps.md))
where independent views (`Target::Agent`, `Target::Namespace`, `Target::Diff`,
`Target::Settings`, plus `Agents Monitor`) compose side by side with Acme-style
tags and zero private business database. Today, however, package management and
memory exploration are crammed into `Settings → EXTENSIONS` (`mcp.rs`,
`skills.rs`, `memory.rs`, `integrations.rs`) and rely on spawning `alan q ...`
CLI subprocesses in `cli_bridge.rs`.

Phase 1A (`unify-quartermaster-package-model`) establishes the full
`/mnt/package` `aP` tree and unified composable package model. Phase 1B lifts
`Quartermaster` and `Memory` onto first-class Desktop Tiles over pure `aP` and
removes all extension clutter from `Settings`.

## Goals / Non-Goals

**Goals:**
- Add `Target::Quartermaster` (tag `/mnt/package`) and `Target::Memory` (tag
  `/mnt/mem`) to `apps/alan-gui`'s desktop tile board, Dock, app menu, and Quick
  Open (`⌘K`).
- Drive `Quartermaster` strictly over `aP` (`/mnt/package/installed/*`,
  `/mnt/package/events`, `/mnt/package/ctl`, and per-package `ctl`), deleting
  the legacy `cli_bridge.rs` package-management subprocess functions.
- Provide full day-1 package ergonomics: unified facet filtering, built-in
  `/man` & `--help` viewer, adjacent `Namespace` jump to `/mnt/<id>`, explicit
  `Catalog|Manuals|Active` + `ro|rw` + `network_domains` controls, Host Store
  secret binding, and local/`SKILL.md`/`mcp.json` import.
- Promote `Memory` to its own Desktop Tile over `/mnt/mem` and remove the
  `EXTENSIONS` section from `Settings` (renaming `Integrations` to `External
  Clients` under `System`).
- Keep every touched source file cleanly under the Rust source-size cap and
  retire duplicated Settings code first.

**Non-Goals:**
- No separate `Quartermaster.app` macOS application bundle (Desktop Tile inside
  `Alan.app` first; pure `aP` keeps future Fusion pop-out clean).
- No remote Tap browsing, TUF signature verification, or upgrade Permission-Diff
  flows yet (owned by Phase 2 `add-signed-quartermaster-remote-distribution`;
  Phase 1B structures the `Quartermaster` layout so Phase 2 adds Discover/Tap
  and Diff views without rewriting the tile).
- No external vertical app mounts (`Slowpage`, `M3`, `Cadio`) inside
  `Quartermaster`; those remain inspected in `Namespace`.
- No secret bytes transmitted through `/mnt/package` or CLI arguments.

## Decisions

### 1. Desktop Tile Model & Navigation (`Target::Quartermaster`, `Target::Memory`)
- Extend `desktop::layout::Target` with `Quartermaster` (Acme tag
  `/mnt/package`) and `Memory` (Acme tag `/mnt/mem`), matching the singleton
  tile behavior of `Settings` while allowing `Quartermaster` and `Namespace`
  to sit side by side on the scrolling desktop.
- Surface both in:
  - System app menu alongside `Agents Monitor` and `Namespace`,
  - Quick Open (`⌘K`) with keywords (`quartermaster`, `q`, `packages`, `skills`,
    `mcp`, `fileserver`, `memory`, `/mnt/package`, `/mnt/mem`),
  - Spatial Dock map when open.
- From any active service in `Quartermaster`'s Inspector, clicking its mount
  path (`/mnt/github`, `/mnt/mcp/<id>`, etc.) calls `store.browse_active("/mnt/<id>")`
  to open or focus an adjacent `Target::Namespace` tile at that exact tree.

### 2. Pure `aP` Data Flow and Duplication Retirement
- **Retire first**:
  - Delete `apps/alan-gui/src/settings/mcp.rs` and `apps/alan-gui/src/settings/skills.rs`.
  - Remove `SettingsTab::Mcp`, `SettingsTab::Skills`, and `SettingsTab::Memory`
    from `SettingsTab` and `settings/mod.rs`.
  - Move `settings/memory.rs` out of Settings into a focused `Memory` tile module
    reading `/mnt/mem` over `aP`.
  - Rename `SettingsTab::Integrations` → `SettingsTab::ExternalClients` under
    `Settings → System`.
  - Remove `list_packages_sync`, `enable_package_sync`, `disable_package_sync`,
    `uninstall_package_sync`, and `install_mcp_json_sync` from
    `apps/alan-gui/src/cli_bridge.rs` and `store_cli.rs`.
- **Pure `aP` client for `/mnt/package`**:
  - On opening `Quartermaster` (or receiving NDJSON events from
    `/mnt/package/events`), `Alan.app` reads `/mnt/package/installed/<pkg>/{manifest.json,provenance.json,binding.json,status}`
    and on-demand `/mnt/package/installed/<pkg>/man/...` over the attached `aP`
    session.
  - Mutations (`install`, `enable`, `disable`, `upgrade`, `uninstall`) commit
    atomically via `/mnt/package/ctl` and `/mnt/package/installed/<pkg>/ctl`.
  - Setting a declared Host Store secret invokes the Host credential adapter
    via stdin pipe (never CLI arguments and never written into `/mnt/package`),
    after which `/mnt/package/installed/<pkg>/status` flips `present: true`.

### 3. `Quartermaster` Tile Information Architecture
- **Left list + right Inspector split** (responsive to tile width, matching
  `Alan.app`'s single design system):
  - **Filter strip**: `All`, `Manuals`, `CLI`, `FileServer`, `MCP Bridge`,
    `LLM Driver`, plus status indicator for `active` / `manuals` / `catalog` and
    `unpinned_runner` warning badges.
  - **Inspector sections**:
    1. Overview (package ID, version, revision hash, provenance, active ref
       count, risk flags).
    2. Grants & Runtime (`Catalog` / `Manuals` / `Active` selector; for
       services: `ReadOnly` / `ReadWrite` toggle and clickable `/mnt/<id>`
       Namespace link; for networked commands/services: declared
       `network_domains` allowlist and explicit network toggle).
    3. Secrets (`required_secrets` / `required_adc` readiness badges with
       masked input prompt routed to Host Store stdin).
    4. Manuals & Help (rendered `/man/...` files and command `--help` summary).
  - **Install / Import sheet**: choose local directory (via explicit Host Mount
    or folder picker), import `SKILL.md` bundle, or paste `mcp.json`; preview
    normalized facets, requested domains/secrets, and any `unpinned_runner`
    warning before committing.

### 4. `nsh-ui-sdk` Channel A Semantic Surface
- Replace retired `alan.settings.mcp` / `alan.settings.skills` /
  `alan.settings.memory` identifiers with structured `alan.quartermaster.*` and
  `alan.memory.*` parts.
- Keep all mutating package controls (`alan.quartermaster.install`,
  `alan.quartermaster.binding`, `alan.quartermaster.uninstall`,
  `alan.quartermaster.secret`) guarded by two-phase `confirmToken` confirmation
  and Channel B read-only restrictions.

## Risks / Trade-Offs

- **GUI running before an instance is attached**: If the user opens
  `Quartermaster` from a blank desktop with no attached `alan9` boot yet,
  `Alan.app` attaches to (or lazily starts) the canonical single-instance Host
  (ADR-0072) so `/mnt/package` is served by Package Service rather than falling
  back to a second direct-store code path.
- **File size discipline**: Splitting `Quartermaster` cleanly into small modules
  (`mod.rs`, `list.rs`, `inspector.rs`, `install.rs`, `ap_client.rs`) ensures
  every file stays well under the 1,000-line cap while shrinking `settings/mod.rs`
  and `cli_bridge.rs`.
