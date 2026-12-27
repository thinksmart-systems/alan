# Phase 1B Verification Summary (`add-quartermaster-and-memory-desktop-apps`)

Integrated `main` revision: `360e4b8683aab109e5e224af5180ef8e0cb4eb47` (2026-12-27).

All Phase 1B requirements of [ADR-0074](../../../../docs/adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md) merged to `main` with GitHub Actions CI (`ubuntu-latest` + `macos-latest`), `CodeQL`, `Security`, and `@codex review` green, and their delta specs are synchronized into canonical contracts (preserving `#1583` Dynamic Island, Namespace Switcher, and `Files` tile contracts):

- [`openspec/specs/alan-gui-pro-workbench/spec.md`](../../../specs/alan-gui-pro-workbench/spec.md)
- [`openspec/specs/file-tree-native-alan-gui/spec.md`](../../../specs/file-tree-native-alan-gui/spec.md)

## Merged Pull Requests

| Slice | PR | Merge Commit | Delivered Scope & Verification |
| --- | --- | --- | --- |
| **Docs / ADR-0074 / OpenSpec** | [#1582](https://github.com/thinksmart-systems/alan/pull/1582) | `d856039f928e93dd8dc35a7210d0d136d5c977c0` | Accepted ADR-0074 and Phase 1B OpenSpec definitions; `just openspec-check`, 5/5 CI checks, and `@codex review` (`no major issues`). |
| **Desktop Companion UI & Multi-Domain `/mnt/mem`** | [#1600](https://github.com/thinksmart-systems/alan/pull/1600) | `360e4b8683aab109e5e224af5180ef8e0cb4eb47` | Promoted `Quartermaster` (`/mnt/package`) and `Memory` (`/mnt/mem`) to first-class pure-`aP` Desktop Tiles, retired `Settings → EXTENSIONS` (`settings/mcp.rs` -170 LOC, `settings/skills.rs` -66 LOC, `settings/memory.rs` moved/slimmed to `memory/brief.rs`), renamed `External Clients` under `Settings → System`, removed package subprocess wrappers from `cli_bridge.rs` / `store_cli.rs`, added dynamic read-only multi-domain `/mnt/mem` local-client projection (`LocalMemoryMultiDomainFs`, invisible to Root Agent), Host-bound tile pinning, cancellation-safe `read_range_bounded` reads, saved-vs-boot-effective binding transparency, and Channel A `alan.quartermaster.*` / `alan.memory.*` controls. Local `apps/alan-gui` 439/439 tests + ratchets PASS, 15/15 CI checks green (`Rust Quality (macos-latest)`, `Alan GUI Check (ubuntu)`, `Test Suite (ubuntu-latest)`, `product / Desktop E2E`, `CodeQL`), and `@codex review` (`Didn't find any major issues. Chef's kiss.`, 0 unresolved threads). |

## Archive Sync Verification

- Synced delta specs cleanly into canonical `openspec/specs/` with zero leftover delta markers while preserving `#1583` canonical `Files` / Dynamic Island / Namespace Switcher requirements.
- Verified with `just openspec-check` and `./scripts/check-host-source-boundaries.sh` (0 errors).

Operated runtime: macOS arm64 (local Rust `1.101.0` / `NSH 0.11.0` / `nsh-ui-sdk v0.19.0` Cargo + headless `AgentCoreHarness` + real Unix-socket `AlanOsHost`/`LocalAttachment` + `just quality`, `just deny`, `just openspec-check`; live interactive macOS GUI window not launched) + GitHub Actions `ubuntu-latest` (`Alan GUI Check`, `Test Suite`, `Desktop E2E`, `CodeQL`) and `macos-latest` (`Rust Quality`).
