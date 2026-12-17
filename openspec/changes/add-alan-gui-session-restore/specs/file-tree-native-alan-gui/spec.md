## ADDED Requirements

### Requirement: Quit snapshots managed workspaces as plain files and launch restores to checkpoint without replay
`Alan.app` SHALL read managed rollout continuity from `/agent/history/catalog` and grants from `/mnt/host-mount/grants` over `aP`. When `reopen_on_launch` is enabled, Quit (`⌘Q`) SHALL atomically save managed non-ephemeral tiles and unsent drafts as plain files under `gui-session/`. The next launch SHALL automatically resume those tiles to their latest checkpoints in idle/paused state without replaying interrupted work, auto-submitting drafts, or inheriting approvals.

#### Scenario: Graceful quit and relaunch restores managed workspaces and drafts without replay
- **WHEN** a user quits `Alan.app` (`⌘Q`) with `reopen_on_launch` enabled while managed non-ephemeral hosts are open (including one interrupted while running and one with an unsent composer draft)
- **THEN** `Alan.app` writes plain restore files under `gui-session/` (`state.json`, `slots/<id>/meta.json`, `slots/<id>/draft`) with `clean_shutdown: false`, runs graceful shutdown, and marks `clean_shutdown: true` and `shutdown_verified: true` once all managed hosts exit cleanly
- **AND** on next launch without `--open` or `--attach`, `Alan.app` restores tile order, focus, and unsent drafts and spawns `alan host serve --resume=<rollout_id>` per saved slot using recorded posture and revalidated grant IDs
- **AND** each resumed host opens at its latest checkpoint in idle/paused state without auto-submitting the draft, replaying interrupted commands, or inheriting pending approvals, and interrupted slots show an inline notice explaining that execution was stopped on quit

#### Scenario: Ephemeral and external terminal instances are excluded from workspace restore
- **WHEN** a user quits `Alan.app` while an `Ephemeral` managed host and an externally started terminal host are present
- **THEN** the Quit confirmation summary notes that ephemeral sessions will not be restored, neither the ephemeral host nor the external terminal host is recorded as a restore slot in `gui-session/`, and the external terminal host is only detached

#### Scenario: Missing project directory or invalid rollout fails visibly per tile
- **WHEN** `Alan.app` launches with a `gui-session/` snapshot containing a slot whose project directory no longer exists or whose `--resume=<rollout_id>` fails
- **THEN** `Alan.app` surfaces an inline diagnostic on that tile with explicit `Start Fresh` (when the directory exists) and `Dismiss` actions without silently starting a fresh session or blocking other valid slots from restoring

#### Scenario: Unclean shutdown or opt-out preference is honored honestly
- **WHEN** a managed host times out or fails during Quit, OR the user disables `reopen_on_launch`
- **THEN** an unverified shutdown leaves `clean_shutdown: false` / `shutdown_verified: false` so the next launch warns the user to check saved work before continuing
- **AND** disabling `reopen_on_launch` removes `gui-session/` on Quit so the next launch starts clean without restoring prior workspaces
