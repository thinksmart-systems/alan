## Context

`Alan.app` currently implements:
- Window close (`⌘W`) keeping managed hosts alive (`keep_alive_on_close: true`).
- Explicit Quit (`⌘Q`) inspecting every managed instance's root and peer
  activity (`apps/alan-gui/src/activity.rs`), prompting when any managed work is
  `running`, `waiting`, `partial`, or `waking`, and then closing stdin pipes on
  Finder mounts (`alan ns reify`) and managed hosts (`alan host serve`) with a
  30s graceful shutdown window (`apps/alan-gui/src/host_runner.rs`).
- Lightweight preference persistence (`gui-prefs.json` in
  `~/Library/Application Support/Alan/` or `$HOME/.config/alan/`) saving only
  `last_project_key`, `theme`, and `posture`.
- File-native `aP` projections for every runtime fact, including
  `/agent/history/catalog` (which already exposes `current_rollout_id` and
  `ephemeral`), `/mnt/host-mount/grants`, `/proc/<pid>/status`, and
  `/agent/<pid>/*`.

When users quit and reopen `Alan.app`, they want their open workspaces back
immediately—like macOS "Reopen windows when logging back in"—without manual
per-tile clicking, while keeping Alan's **everything-is-file** boundaries and
guaranteeing that nothing interrupted starts executing on its own.

## Goals / Non-Goals

### Goals
- Source all runtime recovery metadata exclusively from existing `aP` namespace
  files (`/agent/history/catalog`, `/mnt/host-mount/grants`, `/proc/<pid>/*`,
  `/agent/<pid>/*`)—no new CLI stdout side-channels and no direct System Store
  reads.
- Store client-local UI restore state as plain, inspectable, discardable files
  under `gui-session/` beside `gui-prefs.json` (plain UTF-8 `draft` files plus
  minimal JSON metadata).
- Automatically reopen saved managed workspaces on launch (when
  `reopen_on_launch` is enabled) by spawning
  `alan host serve --resume=<rollout_id>` per saved slot and rebinding restored
  tiles and drafts seamlessly.
- Guarantee **checkpoint-only resumption**: resumed hosts load their latest
  durable checkpoint in idle/paused state and **never** automatically continue
  interrupted turns, replay commands, auto-submit restored drafts, or inherit
  pending approvals.
- Surface honest exit status inline on resumed tiles (`Interrupted while
  running`, `Waiting for input when closed`, or `Shutdown unverified`).
- Exclude `Ephemeral` instances and externally started terminal instances from
  managed restore slots.
- Handle missing directories, deleted/invalid rollouts, and revoked grants
  per-tile without blocking startup or silently starting fresh sessions.

### Non-Goals
- No companion SQLite/KV database and no duplication of conversation history or
  tape contents inside GUI restore files.
- No new IPC/RPC endpoints or stdout readiness side-channels in `crates/alan`.
- No ambient background daemon while `Alan.app` is closed.
- No OS-level process freezing/hibernation of in-flight shell commands or LLM
  streams.
- No kernel-level `pending_submission_ids` persistence or debounced
  crash-recovery snapshots (deferred to Phase 2 and Phase 3).

## Decisions

### 1. Read `current_rollout_id` and `ephemeral` over `aP` from `/agent/history/catalog`
Instead of adding a side-channel `rollout_id` field to `alan host serve`'s
stdout `instance_ready` JSON, `Alan.app` reads `/agent/history/catalog` over
`aP` (already mounted for `AgentActorView::Client` and already referenced in
`apps/alan-gui/src/desktop/namespace.rs` as `HISTORY`).
- Always reflects the live root rollout even if the user switched rollouts
  mid-boot via `/agent/history/ctl`.
- Authoritatively reports `ephemeral: bool` so ephemeral sessions are excluded
  from restore.
- Requires zero changes to `crates/alan` or `alan-os-host-lifecycle`.

### 2. Everything-is-file client-local restore layout (`gui-session/`)
Store the discardable UI restore state as plain, human-inspectable files under
`~/Library/Application Support/Alan/gui-session/` (or
`$HOME/.config/alan/gui-session/`), written atomically via temp-file + rename:

```text
gui-session/
  state.json            # { version: 1, saved_at_unix, clean_shutdown, focused_slot, slot_order }
  slots/
    <slot_id>/
      meta.json         # { project_key, project_dir, rollout_id, posture, grant_ids,
                        #   stage_tab, was_running, had_pending_requests, shutdown_verified }
      draft             # plain UTF-8 text of the unsent composer draft (omitted if empty)
```

- **Why plain files**: Inspectable with standard `ls`/`cat`/`rm`, zero opaque
  database state, unsent drafts stay readable raw text without JSON escaping,
  and deleting `gui-session/` cleanly resets restore state with zero side
  effects on Alan's authoritative rollouts or Memory Store.
- **Two-phase shutdown marker**:
  1. When `Store::quit_now()` begins and `reopen_on_launch` is enabled, write
     `gui-session/` with `clean_shutdown: false` and per-slot
     `shutdown_verified: false`.
  2. After `host_runner::shutdown_all()` completes, update each slot's
     `meta.json` (`shutdown_verified`) and `state.json` (`clean_shutdown: true`
     when `stop_failures` is empty; left `false` if any host timed out or
     failed).
  3. If `reopen_on_launch` is unchecked, remove `gui-session/` during
     `quit_now()`.

### 3. Quit modal & Settings UX
- Persist `reopen_on_launch: bool` (default `true`) in `GuiPrefs`
  (`apps/alan-gui/src/prefs.rs`) and expose it in Settings -> General.
- Add a checkbox in `confirm_quit_modal` (`apps/alan-gui/src/lib.rs`) bound to
  `reopen_on_launch`: `Reopen workspaces on next launch`.
- When all managed hosts are idle (no quit-confirmation modal needed), still
  honor `GuiPrefs::reopen_on_launch` so clean idle quits also restore
  automatically on next launch.
- When any managed host is `Ephemeral`, note explicitly in `stop_summary()`
  that ephemeral sessions will not be restored.

### 4. Automatic Launch Restoration Flow
- On startup, if `GuiPrefs::reopen_on_launch` is `true`, no explicit CLI
  override (`--open` / `--attach`) suppresses restore, and
  `gui-session/state.json` exists and parses as `version == 1`:
  - Restore tile order, focus, `stage_tab`, and `draft` immediately into
    `Desktop` (`Target::RestoringSlot(slot_id)` while booting).
  - Dispatch slot restoration with bounded concurrency (focused slot first,
    e.g., max 2–3 concurrent spawns):
    - Validate `project_dir` exists. If missing, mark the tile as failed inline
      (`Project directory no longer exists`) with a `Dismiss` action and spawn
      nothing.
    - Spawn `alan host serve --cwd <project_dir> --resume=<rollout_id>` with
      the recorded posture and grant IDs (grants are revalidated by
      `alan host serve` under current authority; revoked grants are never
      re-granted).
    - On `instance_ready`, rebind the tile from `Target::RestoringSlot(slot_id)`
      to the new live `Target::Agent(new_boot_id, root_agent)` and hand off the
      preserved `draft` **without auto-submitting it**.
    - If `was_running`, `had_pending_requests`, or `!shutdown_verified`, attach
      a dismissible inline notice on that tile:
      - `Interrupted while running — restored to latest checkpoint. Nothing was replayed automatically.`
      - `Waiting for input when closed — review context before continuing.`
      - `Previous shutdown was not verified — check saved work before continuing.`
    - If `--resume=<rollout_id>` fails (e.g., deleted or corrupt rollout), keep
      the tile in an inline error state with `Start Fresh` and `Dismiss` rather
      than silently starting a fresh session.
  - Clear `gui-session/` once restoration has been dispatched so a crash or
    immediate exit before next Quit does not loop on stale slots; failed slots
    remain visible in memory until dismissed or retried.
- **Explicit CLI launch flags (`--open <dir>` / `--attach <dir>`)**:
  - Honor the explicit CLI target and skip automatic snapshot restore to avoid
    unintended multi-host launches in scripted/CLI workflows.

## Risks / Trade-offs

- **Risk: `/agent/history/catalog` read unavailable on a stalled or booting host
  during Quit**
  - Mitigation: Cache the latest observed `current_rollout_id` and `ephemeral`
    flag per live `Instance` from periodic/initial `aP` polling so `quit_now()`
    never blocks waiting on a stalled host. If no `rollout_id` was ever
    observed for a managed slot, omit `--resume` (or omit the slot if
    `ephemeral` is unknown/true) rather than guessing.
- **Risk: Launch burst if many managed hosts were open**
  - Mitigation: Bounded concurrency (focused slot first, max 2–3 concurrent
    spawns) keeps startup responsive.
- **Risk: File size ratchet in `apps/alan-gui/src/state.rs` and `lib.rs`**
  - Mitigation: Isolate all `gui-session/` file I/O in
    `apps/alan-gui/src/session_snapshot.rs`.
