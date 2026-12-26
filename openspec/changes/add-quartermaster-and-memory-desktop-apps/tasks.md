## 1. Settings Slimming & Legacy Bridge Removal (`apps/alan-gui`)
- [x] 1.1 Remove the `EXTENSIONS` navigation group and retire `SettingsTab::Mcp`, `SettingsTab::Skills`, `SettingsTab::Memory`, `src/settings/mcp.rs`, and `src/settings/skills.rs`.
- [x] 1.2 Rename `SettingsTab::Integrations` to `SettingsTab::ExternalClients` and place it under `Settings → System` alongside `General`, `Workstation`, `Remote`, and `Companion`.
- [x] 1.3 Delete `cli_bridge.rs` / `store_cli.rs` package-management CLI subprocess wrappers (`list_packages_sync`, `enable_package_sync`, `disable_package_sync`, `uninstall_package_sync`, `install_mcp_json_sync`).

## 2. Pure `aP` `Quartermaster` Desktop Tile (`apps/alan-gui`)
- [x] 2.1 Add `Target::Quartermaster` (tag `/mnt/package`) to `desktop::layout`, Dock, app menu, and Quick Open (`⌘K`).
- [x] 2.2 Implement the pure `aP` `/mnt/package` client subscribing to `/mnt/package/events`, reading `installed/<pkg>/{manifest.json,provenance.json,binding.json,status,man/...}`, and committing mutations via `ctl`.
- [x] 2.3 Build the unified `Quartermaster` UI (`Installed` facet filters, `Inspector` with `/man` & `--help` viewer, adjacent `Namespace` jump to `/mnt/<id>`, `Catalog|Manuals|Active` + `ReadOnly|ReadWrite` + `network_domains` controls, Host Store secret stdin entry, and local/`SKILL.md`/`mcp.json` Install/Import with pre-install facet & `unpinned_runner` preview).

## 3. First-Class `Memory` Desktop Tile (`apps/alan-gui`)
- [x] 3.1 Add `Target::Memory` (tag `/mnt/mem`) to `desktop::layout`, Dock, app menu, and Quick Open (`⌘K`).
- [x] 3.2 Move memory exploration out of `Settings` into a dedicated `Memory` tile projecting `/mnt/mem` over `aP` with domain filtering and BM25/CJK search.

## 4. Semantic Bridge & Headless UI Verification (`apps/alan-gui`)
- [x] 4.1 Update `src/agent_bridge.rs` and `src/agent_bridge_tests*.rs` to retire `alan.settings.{mcp,skills,memory}` and cover confirmation-gated `alan.quartermaster.*` and `alan.memory.*` controls.
- [x] 4.2 Add headless `nsh` UI behavior tests covering unified facet filtering, `/man` inspection, adjacent `Namespace` jump, `Catalog|Manuals|Active` transitions, `unpinned_runner` badges, Host secret stdin plumbing (zero secret echo/argv), `Memory` tile search, and absence of `Settings → EXTENSIONS`.

## 5. Verification, PR Review & Archive Readiness
- [ ] 5.1 Run `just openspec-check`, `just guard-host-source-boundaries`, `just quality`, `just test`, and `apps/alan-gui` headless/desktop verification (`Operated runtime:` recorded explicitly, with per-file line deltas confirming Settings/CLI bridge shrinkage).
- [ ] 5.2 Open PR, pass CI and `@codex review`.
- [ ] 5.3 After merge, sync delta specs into `openspec/specs/alan-gui-pro-workbench/spec.md` and `openspec/specs/file-tree-native-alan-gui/spec.md`, and archive under `openspec/changes/archive/YYYY-MM-DD-add-quartermaster-and-memory-desktop-apps/`.
