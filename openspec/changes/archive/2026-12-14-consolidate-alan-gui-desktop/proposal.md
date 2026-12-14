## Why

The spatial desktop still shares project selection with a sidebar, a second
Activity screen and a Files inspector. A user can switch projects in one
surface while another keeps a stale path or selection. ADR-0068 calls for
one desktop before introducing more services.

## What Changes

- Keep Dock for the continuous viewport, Quick Open for targets and commands,
  and Namespace for on-demand files and history.
- **BREAKING** Remove the sidebar, Activity home, Inspector Files and their
  presentation controls. Retain the actions that matter without the layouts.
- Keep status, unread counts, pending decisions, tokens, cost, Context, Usage,
  explicit Finder mounts and keyboard access.
- Enforce the existing source ceiling in the standalone GUI and require a net
  reduction in Rust source across the consolidation.

## Capabilities

### Modified Capabilities

- `alan-gui-pro-workbench` defines the desktop surfaces and retired controls.
- `alan-gui-workbench-ux` keeps the Inbox quiet during navigation.
- `alan-gui-nsh-ui-sdk` keeps keyboard access and the viewport allowlist.
- `file-tree-native-alan-gui` preserves offline standalone builds.
- `repository-quality-gate` ratchets GUI source sizes alongside the core.

## Impact

Touches the GUI, its automation clients and repository checks. No changes to
aP, Host grants, Ledger storage, scheduling or Phase 3–5.
