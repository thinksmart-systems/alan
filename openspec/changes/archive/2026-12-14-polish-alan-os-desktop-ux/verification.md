# Alan OS Desktop UX Polish Verification

Operated runtime: macOS arm64 (local release build via `./scripts/install-app.sh --local`, installed `/Applications/Alan.app` + `~/.local/bin/alan` CLI and live `--probe` smoke check, `apps/alan-gui` offline unit/`live_smoke` tests, and `just openspec-check`; no interactive GUI window click-through or paid LLM provider calls).

## Delivery Summary

All P0–P2 items in `tasks.md` landed on `main` across four PRs:

- **P0 (`#1338`, `3fff4e1c`)**: Removed global `Tab` mount hijack, registered `/` and `@` popovers on `AgentLayerStack` for LIFO `Esc`, fixed Command Palette and Mount Picker keyboard navigation, added `Enter`/`⌘Enter` submission on Blank and Delegation views, persisted `default_mode` in `GuiPrefs`, added optimistic user message display and off-UI-thread directory scanning, unified destructive confirmation modal (`DialogParts`), direct `✕` queue cancellation, and `28–32px` hit targets.
- **P1 (`#1344`, `b4e36a48`)**: Removed ghost sidebar and dead breadcrumb, merged tile header into a `38px` Acme Tag Bar, restricted Yield Bar to background/non-focused projects, implemented adaptive Tile + Scroll layout, micro-wireframe Dock minimap, Settings-as-a-tile, and 4-group `AutocompleteParts` slash commands with two-stage pickers.
- **Consolidation alignment (`#1349`, `78e2d6d1`)**: Retired task 3.4 alongside Activity home removal and synced the five desktop consolidation contracts.
- **P2 (`#1348`, `94762cfb`)**: Unified `0–2px` Swiss corner radii (`R_SM = 0`, `R_MD = 2`), moved secondary runtime jargon into progressive disclosure, switched Starter Prompts to prefill + focus Composer, and converted theme tokens to reactive closures with stable `each` keys.

Canonical requirements are synced to `openspec/specs/alan-os-desktop-ux/spec.md`.

## Checked

- `./scripts/install-app.sh --local`: Built `alan` CLI (`0.1.11`) and `Alan.app` (`0.2.0`) in release mode for `aarch64-apple-darwin`, compiled `AppIcon.icns`/`Assets.car` via `actool`, ad-hoc signed `Alan.app`, installed `/Applications/Alan.app`, and linked `~/.local/bin/alan -> /Applications/Alan.app/Contents/Resources/bin/alan`.
- Installed bundle & CLI smoke:
  - `/usr/bin/plutil -lint /Applications/Alan.app/Contents/Info.plist`: `OK`.
  - `codesign --verify --deep --strict --verbose=2 /Applications/Alan.app`: `valid on disk`, `satisfies its Designated Requirement`.
  - `~/.local/bin/alan --version`: `alan 0.1.11`.
  - `/Applications/Alan.app/Contents/MacOS/Alan --probe` (no live host): `0 candidate(s)`.
  - Live `aP` attachment smoke: launched isolated `~/.local/bin/alan host serve --ephemeral --no-auto-mount --state-dir <tmp>` and ran `/Applications/Alan.app/Contents/MacOS/Alan --probe`, which discovered `1 candidate(s)`, attached over `aP`, read `/agent/8 · Idle · 0 messages · 0 actions · 0 pending · plan 0`, printed the `alan attach` command, and returned to `0 candidate(s)` after host shutdown.
- `apps/alan-gui` tests (`cargo test --locked --offline` and `cargo test --locked --offline --example live_smoke`): `152 passed; 0 failed` library tests and `1 passed; 0 failed` `live_smoke` test.
- `just openspec-check`: passed (`test-openspec-current-surfaces.sh`, `check-openspec-current-surfaces.sh`, `openspec validate --all`, and `openspec validate --changes --strict`).

## Unchecked & Residual Notes

- **Unchecked**: Interactive macOS window launch/visual click-through and live paid LLM provider turns were not exercised during this archive pass (covered by prior desktop verification in `#1349` and mocked/unit tests in `apps/alan-gui`).
- **Real-environment dogfooding notes**:
  - The installed GUI executable inside the bundle is `/Applications/Alan.app/Contents/MacOS/Alan` (renamed from Cargo's `alan-gui` binary by `scripts/assemble-macos-app.sh`).
  - `scripts/install-app.sh` line 6 comment references `Contents/MacOS/alan`, whereas the actual bundled CLI and symlink target is `Contents/Resources/bin/alan` (works as installed; minor comment drift).
  - `scripts/install-app.sh --local` assembles the bundle under `apps/alan-gui/dist/Alan.app`, which is not currently gitignored and leaves an untracked `apps/alan-gui/dist/` directory in the checkout until removed.
  - Local Cargo emitted a non-fatal global cache auto-clean warning (`Permission denied` on `~/.cargo/registry/src/.../reqwest-0.13.4/Cargo.toml`) without affecting the build.
