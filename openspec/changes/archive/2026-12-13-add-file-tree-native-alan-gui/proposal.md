# Proposal

> **ADR-0068 scope** · This change owns Host lifecycle, attachment and explicit client writes.
> The original workbench milestones below record earlier designs. The current delta
> supersedes conflicting layout, version and execution assumptions. Checked tasks
> alone do not establish delivery. See [verification](verification.md) for the merged work and its limits.

## Why

[ADR-0064](../../../../docs/adr/0064-file-tree-native-alan-gui-direction.md) defines `Alan.app` as a File-Tree-Native macOS HITE workbench on `nsh` over `aP`, keeping terminal workflows first-class without private databases, embedded PTYs, or ambient background daemons. Before wiring live host integration (`EmbeddedAlan`, `AgentActorView::Client`, `alan attach`), the team needs one owning OpenSpec change capturing the desktop architecture, `aP` state-bridge protocol, `nsh 0.8.0` pure-Rust toolchain rationale (informed by M3 and Slowpage), and a verified fixture-only UI preview package (`apps/alan-gui/`).

## What Changes

- **Design & Ownership Specification (`design.md`, `specs/file-tree-native-alan-gui/spec.md`)**: Specify the three-zone + `⌘K` HITE workbench (`Needs You`, `Inbox`, `Projects`, Root + Workstreams canvas, collapsible `alan9` X-Ray inspector), `aP`-only `ProjectionFrame` / `UiIntent` state bridge, host-managed foreground lifecycle, external terminal handoff via `alan attach --runtime-dir <dir> --agent <path>`, interface gaps to close in Phase 1, and Phase 0–3 acceptance gates.
- **Standalone Phase 0 Static Preview Package (`apps/alan-gui/`)**: Deliver an offline-compilable `nsh 0.8.0` pure-Rust desktop preview using illustrative fixtures only, keeping Alan's root `Cargo.toml`, `Cargo.lock`, and `crates/` untouched.

## Capabilities

### New Capabilities

- `file-tree-native-alan-gui`: Ownership boundaries, three-zone HITE projection surface, `aP` state bridge contract, and fixture-only `nsh 0.8.0` preview workbench for `Alan.app`.

### Modified Capabilities

None.

## Impact

- Consolidates the initial GUI design and Phase 0–3 delivery plan inside OpenSpec (`openspec/changes/add-file-tree-native-alan-gui/`) per repository conventions instead of an external `docs/design/` planning document.
- Keeps existing Alan CLI/TUI runtime crates untouched while providing a compilable `apps/alan-gui/` baseline for future Phase 1 live `aP` wiring.
