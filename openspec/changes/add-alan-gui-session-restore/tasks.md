## 1. File-Native Continuity Observation over aP
- [x] 1.1 Read `current_rollout_id` and `ephemeral` from `/agent/history/catalog` over `aP` in `apps/alan-gui/src/client.rs` / `worker.rs` and cache them on `Instance` (refreshing on attach and rollout changes without blocking Quit).
- [x] 1.2 Add unit tests verifying durable vs ephemeral catalog parsing and graceful fallback when `/agent/history/catalog` is unavailable.

## 2. Plain-File GUI Session Snapshot (`gui-session/`)
- [x] 2.1 Add `reopen_on_launch: bool` (default `true`) to `GuiPrefs` in `apps/alan-gui/src/prefs.rs` and expose it in Settings -> General.
- [x] 2.2 Create `apps/alan-gui/src/session_snapshot.rs` implementing atomic plain-file save/load/clear for `gui-session/` (`state.json`, `slots/<id>/meta.json`, `slots/<id>/draft`) beside `gui-prefs.json`.
- [x] 2.3 Wire two-phase snapshot writing into `Store::quit_now()` and `drain_resources()` completion: write `clean_shutdown: false` before stopping hosts, exclude `Ephemeral` and external terminal instances, and update per-slot `shutdown_verified` + `clean_shutdown: true` after `shutdown_all()` succeeds (or remove `gui-session/` when `reopen_on_launch` is unchecked).
- [x] 2.4 Add unit tests for plain-file round-trip, raw UTF-8 draft preservation, ephemeral/external exclusion, unclean shutdown marking, and corrupted/missing snapshot fallback.

## 3. Automatic Launch Restore & Honest Status UX
- [x] 3.1 Add `Reopen workspaces on next launch` checkbox and ephemeral non-restorable notice to `confirm_quit_modal` / `stop_summary()`.
- [x] 3.2 Add `Target::RestoringSlot(String)` to `apps/alan-gui/src/desktop/layout.rs` and implement bounded-concurrency launch restoration in `Store::start()` (focused slot first, skipped when `--open` or `--attach` is passed).
- [x] 3.3 Spawn `alan host serve --resume=<rollout_id>` per valid slot with recorded posture and grant IDs, rebind to the new live boot on `instance_ready`, hand off restored `draft` without auto-submitting, and display inline status notices when `was_running`, `had_pending_requests`, or `!shutdown_verified`.
- [x] 3.4 Surface per-tile inline diagnostics (`Start Fresh` / `Dismiss`) when `project_dir` is missing or `--resume=<rollout_id>` fails, without silently starting fresh sessions or blocking other slots.
- [x] 3.5 Add behavior-driven tests in `apps/alan-gui` verifying: auto-restore spawns `--resume=<rollout_id>` for saved durable slots, skips ephemeral/external slots, never auto-submits drafts or replays interrupted work, respects `reopen_on_launch = false` and `--open`/`--attach` overrides, and degrades gracefully on missing paths/rollouts.

## 4. Verification, Review & Archive Readiness
- [ ] 4.1 Run `just openspec-check`, `just quality`, and `apps/alan-gui` offline checks (`cargo check --offline --locked`, `cargo test --offline --locked`, `CARGO_NET_OFFLINE=true nsh check`).
- [ ] 4.2 Open PR with `Operated runtime:` declaration, pass CI and `@codex review`.
- [ ] 4.3 After merge, sync delta specs into `openspec/specs/file-tree-native-alan-gui/spec.md`, then archive this change under `openspec/changes/archive/YYYY-MM-DD-add-alan-gui-session-restore/`.
