## Why

`Alan.app` already guards explicit Quit (`⌘Q`) when managed hosts have running,
waiting, or incomplete activity and performs graceful stdin-EOF checkpoint and
shutdown. However, on the next launch the desktop only restores
`last_project_key`, theme, posture, and window bounds (`gui-prefs.json`).
Users lose their open multi-project tile layout, unsent composer drafts, and
running workspace context—forcing manual re-opening and re-selection through
the Work Catalog or CLI `--resume`.

We want frictionless macOS-like quit-and-reopen continuity that strictly
follows Alan's **everything-is-file** architecture and core safety invariants:
read runtime continuity exclusively from `aP` namespace files (no stdout
side-channels, no private business DB, no System Store peering), keep no
ambient daemon when `Alan.app` is closed, revalidate authority on resume, and
**never automatically continue or replay** interrupted turns, tool commands, or
pending approvals.

## What Changes

Introduce **Phase 1: Automatic Workspace Session Restore** for `Alan.app` built
entirely on `aP` namespace files plus a small, plain-file client-local restore
directory (`gui-session/` alongside `gui-prefs.json`):

1. Read each managed host's live `current_rollout_id` and `ephemeral` status
   directly over `aP` from the existing `/agent/history/catalog` file (alongside
   existing `/mnt/host-mount/grants`, `/proc/<pid>/status`, and `/agent/<pid>/*`
   projections)—requiring zero changes to `alan host serve` readiness JSON or
   private Store access.
2. Persist `Alan.app`'s client-local workspace restore state on Quit as plain,
   inspectable, discardable files under `gui-session/` (`state.json` +
   `slots/<id>/meta.json` + `slots/<id>/draft`) with a two-phase
   `clean_shutdown` flag and a macOS-style `Reopen workspaces on next launch`
   preference (default disabled). Ephemeral and externally started terminal
   instances are excluded.
3. On next launch, when `reopen_on_launch` is enabled and a valid `gui-session/`
   snapshot exists (and no `--open`/`--attach` CLI override is given),
   `Alan.app` restores local tiles and drafts. A separate explicit Continue
   requests a scoped checkpoint from the canonical Host, verifies the source
   and leaves the Process idle or paused, never automatically continuing
   interrupted turns, replaying commands, auto-submitting drafts, or inheriting
   pending approvals. Interrupted or unverified slots surface an explicit inline
   notice, and missing directories or invalid rollouts fail visibly per-tile
   with `Start Fresh` / `Dismiss` without blocking startup.

## Capabilities

### New Capabilities

- None. This change extends the existing desktop capability.

### Modified Capabilities

- `file-tree-native-alan-gui`: Add `aP`-sourced workspace snapshot persistence
  as plain files on Quit and automatic checkpoint-only restoration on launch
  (respecting `reopen_on_launch`), preserving drafts and honest interruption
  notices while excluding ephemeral and external terminal instances.

## Impact

- **Crates / Apps**:
  - `apps/alan-gui/` only: `prefs.rs`, new `session_snapshot.rs`, `client.rs`,
    `state.rs`, `activity.rs`, `desktop/mod.rs`, `desktop/layout.rs`, and
    `lib.rs`. No changes to `crates/` or root `Cargo.toml`.
- **Architecture alignment**:
  - Strictly adheres to **everything is file**: runtime continuity is read from
    `/agent/history/catalog` and `/mnt/host-mount/grants` over `aP`, and
    client-local UI restore state is stored as plain inspectable files (no
    companion DB, no opaque binary cache, no stdout side-channel).
  - Preserves ADR-0064 (no ambient daemon when `Alan.app` is closed) and
    `alan-os-host-lifecycle` restart invariants (new boot identity on resume,
    current authority revalidated, reliable pending work stays paused, unknown
    effects are never replayed automatically).
- **Future phases (out of scope for this change)**:
  - Phase 2: File-driven Host quiesce control (e.g., via `aP` control files) to
    record `turn_interrupted` tape events and preserve `pending_submission_ids`
    without losing queued inputs on shutdown.
  - Phase 3: Debounced incremental plain-file snapshot updates during live
    editing to cover crashes / `kill -9` / power loss.
