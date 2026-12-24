# Phase A Verification Summary (`add-workstation-personal-root`)

Integrated `main` revision: `1e677977b0260ff6e6adf68e739c41a55b5c265e` (2026-12-24).

All four implementation slices of [ADR-0073](../../../../docs/adr/0073-workstation-host-personal-root-and-reverse-terminal.md)
Phase A merged to `main` with required GitHub Actions CI (`ubuntu-latest` +
`macos-latest`) and `@codex review` gates green, and their delta requirements
are synchronized into canonical specs:

- [`openspec/specs/host-directory-mounts/spec.md`](../../../specs/host-directory-mounts/spec.md)
- [`openspec/specs/agent-mount-escalation/spec.md`](../../../specs/agent-mount-escalation/spec.md)
- [`openspec/specs/os-boundary-security/spec.md`](../../../specs/os-boundary-security/spec.md)

## Merged Implementation Slices

| Slice | PR | Merge Commit | Merged (UTC) | Delivered Contract & Recorded Evidence |
| --- | --- | --- | --- | --- |
| **A1 — Two-Layer Secret Guard** | [#1531](https://github.com/thinksmart-systems/alan/pull/1531) | `cc4770948b438efd741e6ad9356db063127ee495` | 2026-12-23 21:13:19Z | Layer 1 structural exclusions (`~/Library/`, CLI credential trees, Alan stores) hidden from `readdir`, denied on `walk`, non-escalatable, mirrored into macOS Seatbelt and Linux Landlock; Layer 2 filename-pattern redaction (`secret-redacted`) with single-use, PID- and identity-pinned human overrides; `crates/hostfs/tests/policy_proptest.rs`, live Seatbelt/Landlock tests, `just quality`, and `just openspec-check`. |
| **A2 — `/mnt/workstation` & `/mnt/catalog`** | [#1540](https://github.com/thinksmart-systems/alan/pull/1540) | `714bf35519c468d5a632a8dfde568f322c127fad` | 2026-12-24 00:10:41Z | Default `/mnt/workstation` read-only root for canonical `Personal` Root (narrowable/disableable; invisible in `--isolated`/`--ephemeral`) and read-only `/mnt/catalog` FileServer (`crates/service-manager/src/catalog/`) exposing logical identifiers only (zero raw Host paths); local macOS Seatbelt + workspace tests and 16/16 GitHub Actions CI checks (`ubuntu-latest` + `macos-latest`) green. |
| **A4 — V0 `context_tainted` Egress Gate** | [#1530](https://github.com/thinksmart-systems/alan/pull/1530) | `8a8362aa29b90d3f42cdee62977dbaed3062380d` | 2026-12-24 00:42:49Z | Persisted `context_tainted` state and provenance in Agent Machine, propagation from untrusted external inputs and tainted Subagent outputs, frictionless internal workstation work under taint, single-action human Yield for external egress and `/mnt/term` mutations preserving taint until reset; 4 behavior-driven test suites (`context_taint{_tests,_runtime_tests,_mid_turn_tests,_bypass_tests}.rs`), `ubuntu-latest` + `macos-latest` CI, and clean `@codex review`. |
| **A3 — Zero-Prompt JIT RO Leases & Revocation** | [#1543](https://github.com/thinksmart-systems/alan/pull/1543) | `1e677977b0260ff6e6adf68e739c41a55b5c265e` | 2026-12-24 05:46:13Z | Zero-prompt lifecycle-bound JIT Read-Only Leases via `request_mount` (including Tier A MicroVM Guest FUSE RO projection) for user-initiated Workstreams, fail-closed human Yield for externally triggered workers/writes/out-of-domain paths/Layer 2 overrides, and live TUI (`/leases`) + `Alan.app` visibility and one-click revocation; local Seatbelt + headless GUI checks and 17/17 GitHub Actions CI checks (`ubuntu-latest` + `macos-latest`) green. |

## Archive Sync Verification

- Synced delta specs from `openspec/changes/add-workstation-personal-root/specs/` into canonical `openspec/specs/` with zero remaining delta markers (`ADDED Requirements` / `MODIFIED Requirements`).
- Updated [ADR-0073](../../../../docs/adr/0073-workstation-host-personal-root-and-reverse-terminal.md) to reference this archived change and verified all relative links resolve cleanly.
- Verified locally with `just openspec-check` and `just guard-host-source-boundaries` (0 errors; zero Rust code modified in the archive PR).
- Follow-up phases remain tracked independently in active OpenSpec changes (`add-local-vm-workstation-and-browser` for Phase B and `add-reverse-terminal-companion` for Phase C).
