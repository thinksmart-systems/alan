# Design: Alan.app v0.1 (`nsh 0.8.0` File-Tree-Native Workbench)

> **ADR-0068 scope** · This change owns Host lifecycle, attachment and explicit client writes.
> The original workbench milestones below record earlier designs. The current delta
> supersedes conflicting layout, version and execution assumptions. Checked tasks
> alone do not establish delivery. See [verification](verification.md) for the merged work and its limits.

**Status**: App-first HITE workbench in active delivery (`apps/alan-gui/` v0.2): live attachment over `aP`, isolated per-project `alan host serve --cwd <dir>` lifecycle hosting (via the bundled `alan` CLI binary so `alan-os-host` stays out of `apps/alan-gui`'s Cargo graph), tactile Macintosh material/acoustics + continuity motion, and phased `Namespace` / `Tape` / `Graph` + `Settings & Extensions` surfaces (see `tasks.md`). It is distinct from the retired Alan for macOS terminal host.

## 1. Ownership and Lifecycle

- **Alan remains the single source of runtime truth.** `/proc/<pid>` owns Process lifecycle; AgentFS owns IO, requests, Actions, and Machine projections; rollouts/checkpoints own durable evidence; Project Ledger is a read-only index and cross-run continuity hint, not a live Process or authorization record. The GUI holds only discardable views, selection state, and read offsets—no private business database, no direct System Store host-path reads, and no bypass into agent-engine, Service Manager, or internal event subscribers.
- **All runtime state flows over `aP`.** Production reads and writes project through `AgentActorView::Client`. Client writes remain bounded to `io/input`, `machine/ctl`, and `requests/<id>/response` under existing file contracts; the GUI never writes directly to tape, Ledger, grants, diffs, or `git` worktrees, and introduces no parallel JSON-RPC/HTTP control channel. This Phase 0 skeleton performs no `aP` I/O or writes.
- **App-first managed multi-project lifecycle without a background daemon.** The first operation requiring a managed Host in `Alan.app` can launch an isolated `alan host serve --cwd <dir>` child process from the bundled `Alan.app/Contents/MacOS/alan` binary (holding stdin open so EOF triggers graceful checkpoint & shutdown) and attaches over `aP`. Closing the window (`⌘W`) keeps App-hosted projects running (`keep_alive_on_close: true`); quitting (`⌘Q`) confirms if managed projects are active, stops new submissions, and cleanly checkpoints/stops managed hosts while only detaching externally owned terminal instances. `--ephemeral` / `Fresh` sessions avoid unintended state carry-over; no `launchd` or background `aland` daemon is introduced.
- **Standard terminal remains a first-class peer.** Both the canvas `alan attach…` entry and X-Ray point at the active Focus using the existing CLI contract `alan attach --runtime-dir <dir> --agent <path>` (see `crates/alan/src/cli/attach.rs`), not a bespoke `--socket` flag. Arguments come strictly from validated Host endpoints and `ProcessReference`; the UI never interpolates projected text into a shell. The Phase 0 preview displays an illustrative command string only.

## 2. Three Zones + Command Palette (`⌘K`)

Following **Human Defines → Agent Executes → Human Owns**: reversible execution runs quietly; exceptions, commit boundaries, and evidence verification surface clearly to the human. State text and namespace source paths remain visible rather than relying on color alone.

| Zone / Component | Mapping & Behavior |
| --- | --- |
| Left Rail · `Needs You` | Aggregates pending `requests/*` across **attached** project Processes ordered by project, request scope, and wait duration, distinguishing Action approval, Host Mount, Yield, and Tier-3 sync-back. Clicking a card focuses that project and Process without launching new workflows. Disconnected projects render offline/unknown rather than `0`. |
| Left Rail · `Inbox` / `Projects` | `Inbox` displays `inbox/*` Stateful Cron digests, budgets, and auto-pause notices separately from human decisions (read-only until an owner write contract exists). `Projects` renders active/idle/unread counts from owner project bindings and read-only Ledger projections (started only on explicit open), plus an ephemeral scratchpad entry. |
| Center · Root + Workstreams | Ledger strip shows `persistent` vs `one_off`, Approval Posture, and `task_budget`. Root is the sole `/agent/root` thread; `io/output` and `/mnt/route/log` provide inline workstream receipts (isolation level, status, duration, tokens). Selecting a receipt shifts Focus to `/agent/<pid>` bounded by `/proc/<pid>`. Progress plans read `<agent>/machine/ui/plan`, and `<agent>/machine/ui/{usage,budget}` separates consumption from caps. |
| Center · HITE Approval & Evidence | Cards display target, request type, scope, evidence freshness, and consequence; expanding reveals diffs, `actions/<id>/output`, rollout/checkpoint refs, commands, and policy decisions. Tier-3 CoW / `branchfs` shows owner-supplied baselines/diffs (marking truncation/GC explicitly). Sync-back/Merge and Reject & Steer enable only when backed by owner contracts; Rollback/Checkpoint Fork stays deferred. |
| Right Rail · `alan9` X-Ray | Collapsed by default to avoid eager large reads. Shows `/agent/root`, active AgentFS, `/proc`, `/mnt/route/log`, on-demand tape/Action evidence, `/mnt/grants` visible mounts/access, Execution Isolation, budget caps, bound `q` packages, `/mnt/llm` published roles + visible account `quota`/`cooldown`/pool status (distinguishing unpublished/unknown/stale without exposing credentials or triggering model calls), and read-only `/mnt/mem` evidence links. |
| Global · `⌘K` Palette | Shortcut, visible header button, `Esc` dismiss. Filters typed navigation/view actions (switch Needs You / Inbox / Projects, focus Root/Workstream, toggle X-Ray, open evidence, show attach preview). Never bypasses approvals or evaluates arbitrary shell text. |

Drag-and-drop for Host Mounts hands native selection to the Host authorization adapter to form an ungranted candidate card confirming project, target Process/namespace path, `read-only` (default) vs `read-write`, one-off vs project-bound scope, and permission impact. Raw host paths stay out of AgentFS JSON; UI surfaces only grant identity and namespace path once approved by Host Mount Service.

## 3. Why `nsh 0.8.0` Pure Rust (`--template rust`)

| Reference Input | Adopted vs Excluded |
| --- | --- |
| M3 (`apps/m3-nsh/`, `docs/v0.6-proactive-alan.md`, `docs/agent-interface.md`) | Adopted Rust root registration, native `window()`, signal-driven zones + `mod+k`, quiet digest presentation, and evidence-before-signoff ergonomics. Excluded `nsh-ui-{agent,nsh}`, control IPC, DuckDB, M3 scoped sessions, and tray scheduling. |
| Slowpage (`crates/superreader-typeset/`, `spikes/shell/`, `docs/{nsh,tooling}.md`) | Adopted test stratification: offline Rust model unit tests separate from headless UI assertions and native macOS smoke tests. Excluded NSH 0.4.0 APIs, AppKit/objc2 reader bridges, and custom file-access layers. |
| Local `nsh 0.8.0 (9a8afff)` | `nsh init --template rust` generates `"rust": "."`, `"root": "App"`, `#[component]`, `#[native_module]`, and `AppSource::Rust(Root::of::<App>())`. The preview pins `nsh-{core,base,platform-macos} = "=0.8.0"` (`default-features = false`), drops multi-platform Linux targets and `tsconfig.json`/`App.test.tsx` placeholders so `cargo check --offline --locked`, `cargo test --offline --locked`, and `CARGO_NET_OFFLINE=true nsh check` succeed without npm/network access or QuickJS runtime overhead. |

Component tree in `apps/alan-gui/src/`:
- `App` (`lib.rs`) → `window("main")` with Header (`Commands · ⌘K`, `Show/Hide X-Ray`), collapsible `palette::render` (`palette.rs`), and `WorkspaceRow` containing `navigation::render` (`navigation.rs`), `scroll()` + `canvas::render` (`canvas.rs`), and collapsible `inspector::render` (`inspector.rs`).
- `main.rs` invokes `nsh_platform_macos::run_app(...)`; `components.rs` holds shared theme styles; `projection.rs` holds pure Rust fixture models + unit test (`each_focus_has_its_own_plan_source`). Future Phase 1 adds internal `ap_client`, `projection` parser/reducer, worker↔UI `bridge`, and `host` modules strictly inside `apps/alan-gui/`.

## 4. Internal State Bridge & Identified Runtime Gaps

```text
alan9 owner files ←─ aP ─→ client worker → reducer → ProjectionFrame → nsh Signal
                                         ← UiIntent ← user action
```

1. **Attachment Identity & Subscriptions**: Key attachments by Host boot identity + selected project binding and Processes by `ProcessReference { boot_id, pid }`. Open waitable streams (`/proc/<pid>/wait`, `/agent/<pid>/events`, `requests/events`, `machine/ui/events`) with cursors before reading baselines; events act as invalidation hints triggering bounded re-reads rather than acting as business snapshots.
2. **Core → UI (`ProjectionFrame`)**: Immutable in-process snapshots `{ attachment_epoch, revision, scope, view }` marked `Ready` / `Stale` / `Unavailable` with verified namespace citations; worker coalesces backpressure so the UI thread never blocks on `aP`.
3. **UI → Core (`UiIntent`)**: Separates local UI navigation (`SelectSection`, `Focus`, `ToggleXRay`) from governed operations (`ReadEvidence`, `PrepareAttach`, `SubmitInput`, `RespondToRequest`) carrying `ProcessReference`, `request_id`, observed state, and single-write semantics under owner preconditions (`Pending`, `Submitting`, `ResolvedByOwner`, `Rejected/Stale`, `OutcomeUnknown`).
4. **Known Pre-Wiring Gaps**: Verify `root_transport` client-permission enforcement and per-instance attach socket export in `crates/os-host/src/embed/mod.rs` before Phase 1 wiring; keep Ledger/Inbox/diff/grant/quota panels read-only or unavailable wherever owner-projected `aP` paths are absent rather than reading System Store backing files directly.

## 5. Phase 0–3 Acceptance Gates

- **Phase 0 (This Change)**: Independent `apps/alan-gui/` workspace, locked macOS `=0.8.0` deps, offline `cargo check` / `cargo test` / `nsh check`, Rust source-size/architecture/host-boundary gates cleanly passing without modifying root `Cargo.toml`/`crates/`. (Does not substitute for ADR-0064 terminal Qualification.)
- **Phase 1 (Thin HITE Companion)**: Live `aP` client projections/subscriptions, reconnect recovery, Multi-Root + `alan attach`, Needs You / Inbox / Ledger, receipts, plans, Diff/Action evidence, Host Mount cards, dual-project isolation fixture tests, and close-window detach vs quit shutdown semantics.
- **Phase 2 (`alan9` Surfaces)**: `memfs` proposals/rollbacks, Checkpoint branches/Fork, Quartermaster `q`/Connection governance, and vertical App federation over owner file contracts.
- **Phase 3 (Native Desktop Release Gate)**: Real macOS window keyboard/IME/focus/accessibility checks, concurrent TUI+GUI conflict & backoff regression tests, and standalone bundle/offline install smoke tests.
