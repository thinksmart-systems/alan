## 1. Two-Layer Secret Guard (`crates/hostfs` & `crates/agent-engine`) — PR #1531 (`cc4770948`)
- [x] 1.1 Expand `SandboxSpec::sensitive_read_denylist_for_home` to exclude the full `~/Library/` tree on macOS, missing CLI credential paths (`~/.cargo/credentials*`, etc.), and Alan's `Host Store` / `System Store` paths; mirror Layer 1 exclusions in Seatbelt and `HostDirPolicy`.
- [x] 1.2 Add Layer 2 filename-pattern redaction (`.env`, `.env.*` excluding example/sample/template variants, `*.pem`, `*.key`, `*.p12`, `*credentials*.json`) to `HostDirPolicy` so `readdir` preserves filenames while `open`/`read` returns a structured `secret-redacted` error.
- [x] 1.3 Add explicit single-use, non-persistent human Yield confirmation for reading one Layer 2 `secret-redacted` file, while keeping Layer 1 paths unconditionally non-escalatable.
- [x] 1.4 Add unit and property tests (`crates/hostfs/tests/policy_proptest.rs`) covering Layer 1 hiding/denial, symlink escapes, Layer 2 listing visibility + `secret-redacted` reads, and single-file override non-persistence.

## 2. Workstation Read Root & `/mnt/catalog` (`crates/os-host` & `crates/service-manager`) — PR #1540 (`714bf3551`)
- [x] 2.1 Auto-mount the configured Workstation Read Root (default `$HOME`, configurable to narrow or disable) read-only at `/mnt/workstation` for `Personal` Root on canonical Workstation Host boot while keeping `--isolated`/`--ephemeral` runs default-invisible.
- [x] 2.2 Implement the read-only `/mnt/catalog` FileServer indexing known Workstation repositories, mounted FileServers, installed services, and Workstream summaries with logical identifiers only (zero raw Host paths).
- [x] 2.3 Verify `Personal` Root writes stay bounded to Personal Memory and scratch while `/mnt/workstation` rejects mutations fail-closed.

## 3. Zero-Prompt JIT Read-Only Leases (`crates/service-manager` & `crates/os-host`) — PR #1543 (`1e677977b`)
- [x] 3.1 Extend `request_mount` and `HostMountService` to recognize logical `/mnt/catalog` and `/mnt/workstation` targets and immediately project lifecycle-bound read-only leases (including Guest FUSE read-only projection for Tier A MicroVM) for user-initiated Workstreams without emitting a human Yield.
- [x] 3.2 Enforce fail-closed human Yield requirements for externally/event-triggered automated workers, all `read_write` requests, out-of-domain paths, and Layer 2 overrides.
- [x] 3.3 Surface active JIT Read-Only Leases and one-click revocation in `crates/tui` and `apps/alan-gui`, with integration tests verifying immediate post-revocation failure.

## 4. V0 `context_tainted` Egress Gate (`crates/agent-engine`) — PR #1530 (`8a8362aa2`)
- [x] 4.1 Add persisted `context_tainted` state and taint provenance metadata to Agent Machine and propagate taint from untrusted external inputs (web, `/mnt/github`, `/mnt/gdrive`, third-party MCP, and tainted Subagent outputs) (PR #1530, `8a8362aa2`).
- [x] 4.2 Gate high-impact external egress and reverse `/mnt/term` mutations behind single-action human Yield when `context_tainted == true`, keeping internal workstation work unblocked and preserving taint across single-action approvals until clean reset (PR #1530, `8a8362aa2`).
- [x] 4.3 Add behavior-driven tests covering subagent-to-Root upward injection blocking, frictionless internal work under taint, persistence across checkpoints, and explicit reset (`context_taint*_tests.rs` in PR #1530, `8a8362aa2`).

## 5. Verification, PR Review & Archive Readiness
- [x] 5.1 Run `just openspec-check`, `just guard-host-source-boundaries`, `just quality`, and `just test` across Phase A implementation PRs (#1531, #1540, #1543, #1530) and verify `just openspec-check` and `just guard-host-source-boundaries` for archive sync.
- [x] 5.2 Open PRs with `Operated runtime:` evidence, pass CI and `@codex review` (merged: #1531 A1 `cc4770948`, #1540 A2 `714bf3551`, #1543 A3 `1e677977b`, #1530 A4 `8a8362aa2`).
- [x] 5.3 After merge, sync delta specs into `openspec/specs/{host-directory-mounts,agent-mount-escalation,os-boundary-security}/spec.md` and archive under `openspec/changes/archive/2026-12-24-add-workstation-personal-root/`.
