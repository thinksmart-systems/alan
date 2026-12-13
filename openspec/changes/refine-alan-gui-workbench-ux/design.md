# Design: Alan9 Workbench UX Refinement (`apps/alan-gui/`)

> **ADR-0068 scope** · This change owns work presentation, evidence and scoped input.
> The original workbench milestones below record earlier designs. The current delta
> supersedes conflicting layout, version and execution assumptions. Checked tasks
> alone do not establish delivery. Complete the open reconciliation before archive.

## Context

See `proposal.md` for motivation. `apps/alan-gui/` already runs as a pure-Rust `nsh` client projecting Alan runtime state solely over `aP` (`AgentActorView::Client`, `alan-ap`, `alan-shell`, `alan-agent-protocol`) with `Field` (`Field Silver` / `Field Black`) and `Swiss` editions, deterministic agent `Avatars`, `Tape` checkpoints, and bundled `alan host serve --cwd <dir>` management.

UX audits revealed five structural frictions across `state.rs`, `rail.rs`, `canvas.rs`, `inspector.rs`, and `cli_bridge.rs`:
1. Unlaunched and quiescent projects surfaced as `"sleeping"` behind a manual `Wake` gate instead of landing directly on Root context with transparent lazy boot.
2. Process topology, Workstreams, and `Needs You` / `Inbox` information appeared across multiple panes (`/proc` inspector tab, an expanding Left-Rail tree that shifted vertical project slots, and a duplicate Stage Header collapsible Workstreams strip).
3. Tier-3 isolation was labeled `Worktree` (a Git implementation detail) paired with a manual `Apply Back` action that breaks non-Git personal workflows and forces unnecessary human plumbing.
4. Host Mount drops required extra modal confirmation instead of fast keyboard (`⌘⇧M` / `/mount`) or drag-and-drop Mount Chips above the Composer.
5. Stage lacked a unified `Changes` (`Diff`) view, structured Handoff Receipt Card, and crisp Idle vs. Running Composer affordances.

## Goals / Non-Goals

**Goals:**
- Position `Alan.app` strictly as a calm personal computing workbench for 3–6+ concurrent projects spanning engineering, writing/research, and cron automation—never an IDE, embedded PTY, or anthropomorphic group-chat room.
- Preserve pure `aP` file projection under `AgentActorView::Client` with zero private database and zero standing background daemon.
- Eliminate `sleeping` and `Wake` completely; unify idle/unlaunched states as `idle`, land directly on Root Stage, and lazy-boot `alan host serve` on first submission.
- Replace the old Left-Rail tree + Stage Workstreams strip with a dual-orientation **Micro-Skeuomorphic Project Rack + iOS 6 Split-Drawer Recessed Bay (`Top` Form 3 + `Side` Form 4)**, paired with a full-width Stage and default-collapsed 2-tab Right Inspector—enforcing zero cross-pane redundancy and isomorphic parity across `Field` and `Swiss` (Light/Dark).
- Replace `Worktree` + manual `Apply Back` with mechanism-first `Read-Only` / `Shared` / `Isolated (CoW)` isolation, explicit publication of a fixed handoff, and topology-adaptive delivery.
- Deliver keyboard-first Composer (`Idle` vs. `Running`) and zero-confirmation Mount Chips (`⌘⇧M` / `/mount` / drag-and-drop).

**Non-Goals:**
- Embedded terminal emulator (PTY), multi-file code editor, or 2D `Graph` view (held per YAGNI; `Chat | Tape | Changes` covers linear execution, checkpointing, and diffs).
- `Tape` Checkpoint Fork (deferred until runtime `machine/ctl` exposes a checkpoint-fork command; this change ships per-Checkpoint click-to-rollback).
- Anthropomorphic agent personas, human first names, or `@mention` multi-bot chat rooms.
- Hardcoding GitHub, Codex, or any single forge/review vendor in delivery flows.
- Direct reads of System Store host backing paths or introducing a parallel control channel outside `aP`.

## Decisions

### 1. Product Positioning, Pure `aP` Boundary & Root-First Lifecycle

- **Calm `idle` unification**: Remove `sleeping` and `Wake` from UI state labels, avatars, empty states, and palette entries. Both unlaunched configured projects and quiescent app-hosted projects render as calm `idle`. Externally owned terminal instances appear dynamically in the Project Rack **only when discovered** (zero empty `tty` footprint otherwise), carrying a discreet `tty` indicator without claiming host ownership on quit.
- **Root-First direct landing**: Selecting an unselected project blade in the Project Rack immediately switches straight to Root Stage (`/agent/root`)—keeping the recessed bay closed unless `Pin` is active—displaying:
  1. Last rollout/handoff brief (from read-only Ledger / rollout index if unlaunched, or live `/agent/root` projection if running).
  2. Unread Cron Inbox summary for that project.
  3. Live focused Composer ready for immediate typing.
- **Transparent lazy boot**: Submitting input in an unlaunched `idle` project transitions the project blade `idle → starting... → running`, spawns `alan host serve --cwd <dir>` via the bundled `alan` binary, waits for file-proven `/agent/root` readiness, and delivers the queued submission over `io/input`.
- **Ephemeral Scratchpad & Bind Module**: At the trailing end of the Project Rack (`Top` right end / `Side` bottom end) sit `Scratchpad (--ephemeral)` (launching an ephemeral session isolated from persistent project Ledgers) and the `+` project bind module.

### 2. Dual-Orientation Project Rack (`Top | Side`), Split-Drawer Recessed Bay & Isomorphic Editions

#### Interchangeable Rack Orientations (`RackLayout::Top` & `RackLayout::Side`)

- **`RackLayout::Top` (default, Form 3)**: A full-width horizontal 1U Eurorack chassis strip across the top of the workbench (`~175px` minimum blade width, scrolling horizontally when >5–6 projects), freeing the entire left side for a full-width Stage. Opening a project splits the top chassis open downward via an upward machined pointer notch (`▲`) into a full-width recessed bay (`BAY`), laying out cartridges in a multi-row grid (`~220px` cards, 4–5 per row, max `~230px` height with vertical scroll inside the bay).
- **`RackLayout::Side` (Form 4)**: A fixed vertical 1U Project Rack on the left whose project blades stay at fixed coordinates and never jump vertically. Opening a project pulls out a full-height vertical recessed chassis bay (`BAY`) to the right via a leftward machined pointer notch (`◀`), stacking cartridges vertically for smooth scrolling across 10–20 Workstreams (auto-closing/floating cleanly on narrow `<1100px` viewports unless `Pin` is enabled).
- **Live & CLI Switching**: Orientation switches live via the topbar `Top | Side` segmented control, `⌘K` (`Switch Rack Layout: Top / Side`), and CLI launch option `--rack top|side` (plus `--rack-bay open|closed` for deterministic launch/QA).

#### Open / Close Trigger Cadence

1. **Unselected blade click**: Switches straight to that project's `Root` (recessed bay remains closed, or closes if unpinned).
2. **Bay open / toggle triggers**: Re-clicking the active project blade, clicking its `N WS ▾` latch pill, clicking the Stage Header bay trigger (`Bay · N WS (⌘E)`), or pressing `⌘E` splits open/toggles the recessed bay.
3. **Cartridge click & `Pin`**: Clicking any cartridge inside the bay (`Root`, Workstream, or live child Process) activates that focus on Stage and auto-closes the bay unless `Pin` is enabled inside the bay.

#### Single-Source Layout & Zero Cross-Pane Redundancy

Every piece of state has one canonical home so panes never mirror each other:

| Zone | Canonical Responsibility | Excluded Redundancy |
| --- | --- | --- |
| **Topbar & Global `36px` Yield Bar** | Topbar right holds discreet `⌘K`, `Mounts · N`, `Files`, `Top | Side`, `Field | Swiss`, `Light | Dark`, and `⚙` (`Settings ⌘,`). Global `36px` blocking `Needs You` Yield bar sits above Stage (below Top Rack/Bay in `Top`, below Topbar in `Side`) cycling `[1/N]` across projects (`Approve`/`Deny`, expandable inline `Inspect`, `Jump ↗`, `⌘J`). | Passive Cron Inbox digests never occupy the blocking Yield bar; `Sound` stays in `Settings > General & Sound` and `⌘K` (never cluttering the topbar). |
| **Project Rack (`Top | Side`) & Split-Drawer Recessed Bay (`BAY`)** | Fixed 1U project blades with recessed optical micro-LEDs (`idle`, `running`, orange `yield`), quiet Cron Inbox unread count, `N WS ▾` latch pill, dynamic `tty` badge only when external instances are discovered, and trailing `Scratchpad (--ephemeral)` + `+` bind module. The split-drawer recessed bay is the **single authoritative home** for `Root`, Workstreams, live child Processes (with deterministic geometric/pixel-beacon `Avatars`, zero human personas or `@mention` chat), `Pin` toggle, and the inline `+ New Workstream` creation bar at the bay bottom (creating a stream inserts it immediately as a cartridge without modal dialogs). | Unselected or active 1U blades never expand inline trees; no duplicate Stage Header Workstreams strip; no `/proc` inspector tab; no duplicate `Needs You` list in the Rack. |
| **Center Stage Header & Stage** | Header shows clickable focus breadcrumb (`project / Root ▸ #42 · CoW` → 1-click back to Root), `tty` badge when externally owned, quiet bay trigger (`Bay · N WS (⌘E)`), and `Chat | Tape` (`⌘T`). Stage renders `Chat`, `Tape`, or full-width `Changes` (`Diff` / `⌘D`, `Esc` returns to `Chat`). | Retired duplicate Stage Header collapsible Workstreams strip and inline Workstream creation form; no `Graph` tab (YAGNI); no inline full-screen diff cluttering `Chat`. |
| **Right Inspector (`⌘\`)** | Collapsed by default; toggled via `⌘\` or topbar `Mounts · N` / `Files` capsules; pinnable on wide screens. Pure **2-tab OS X-Ray**: `Mounts & Inbox` \| `Files` (with `Mount in Finder` via `alan ns reify`). | Redundant `/proc` tab removed (process status lives in the Recessed Bay + inline Process Receipts). |

#### Stage Views & Handoff Receipt Card

- **`Chat` View**: Clean narrative stream + collapsed read-only `Action Summary` disclosures + Inline Live Process Receipt Cards (showing process status, avatar beacon, isolation tag, and 1-click dive into `/agent/<pid>`).
- **Structured Handoff Receipt Card**: Rendered when Root or a Workstream completes a unit of work:
  - **Verdict**: 1-line outcome summary.
  - **Proof Chips**: Honest verification badges (`tests passed`, `typecheck`, `lint`, `unverified`, etc.) backed strictly by observed action/check records—never fabricated.
  - **Delivery Anchor**: Topology-agnostic target summary (e.g., local branch merge target, remote branch/PR link, or direct workspace file writes).
  - **Machine Telemetry Strip**: Tabular readout (`elapsed`, `tokens`, `cache`, `cost`, `turns`, `tools`, resolved `isolation backing` such as `APFS clonefile` / `FICLONE` / `git worktree` / `shared`, and expandable executed commands).
  - **Quiet Secondary Actions**: `Diff`, `Rollback`, `Open ↗` (`Editor / Finder ↗`).
- **`Tape` View (`⌘T`)**: Displays durable Checkpoints along the timeline with per-Checkpoint **click-to-rollback** backed by `Alan` runtime `machine/ctl` rollback (`turns_to_rollback_to_frame`). Checkpoint Fork is explicitly deferred pending runtime `machine/ctl` fork support.
- **`Changes` View (`Diff` / `⌘D`)**: Opens full-width unified/structured diff inspection on Stage without leaving the project context; pressing `Esc` returns directly to `Chat`.
- **Discreet External Handoff & Shortcuts**:
  - `Terminal ↗` launches or copies `alan attach --runtime-dir <dir> --agent <path>` pointing to the exact focused `/agent/root` or `/agent/<pid>`.
  - `Editor / Finder ↗` opens the focused workspace or reified view in the user's OS tools.
  - Canonical shortcuts: `⌘K` (Command Palette), `⌘E` (toggle Project Bay), `⌘⇧M` (`mod+shift+m`, avoiding macOS `mod+m` window minimize) / `/mount` (Host Mount picker), `⌘J` (cycle/triage Yield bar), `⌘T` (toggle `Chat | Tape`), `⌘D` (open `Changes` / `Diff`), `⌘\` (toggle Right Inspector), `⌘,` (Settings).

#### Isomorphic `Field` & `Swiss` Editions (Light / Dark)

Both editions share 100% isomorphic split-drawer structure, blade cadence, notch placement, keyboard shortcuts, and WCAG-compliant contrast in Light and Dark modes, while expressing distinct material craft:
- **`Field` (`Field Silver` / `Field Black`)**: CNC anodized 1U blades, crisp top specular chamfer, subtle rail CNC fastener marks, dark micro-perforated backplate with inner top shadow inside the recessed bay, machined `▲`/`◀` pointer notch seamlessly bridging the active blade and dark bay, recessed optical micro-LEDs, `SF Mono` technical chrome, and Signal Orange focal key.
- **`Swiss` (`Swiss Light` / `Swiss Dark`)**: Crisp matte architectural planes, 1px hairlines, `SF Pro` UI with `SF Mono` machine telemetry, Klein Blue / high-contrast accents, and the exact same split-drawer geometry and `▲`/`◀` notch—with zero screws or perforation dots.

### 3. Mechanism-First Isolation & Topology-Adaptive Delivery

- **Isolation Tiers**:
  1. `Read-Only`: Inspect/analyze without workspace mutation.
  2. `Shared`: Direct single-writer workspace execution (ideal for personal notes, research, or serial edits). Conversation checkpoints leave shared writes intact.
  3. `Isolated (CoW)`: Parallel or speculative execution in an isolated copy-on-write workspace.
- **Deterministic Tier-3 Backing Selection**:
  - Prefer OS filesystem copy-on-write first: APFS `clonefile(2)` on macOS and `FICLONE` ioctl on Linux.
  - Fall back deterministically to `git worktree` only when filesystem CoW is unavailable (e.g., unsupported filesystem or cross-volume boundary).
  - Never label Tier-3 as Git-only `Worktree` in user-facing UI selectors or Workstream headers; expose the exact physical mechanism (`APFS clonefile`, `FICLONE`, or `git worktree`) truthfully inside the Handoff Receipt Machine Telemetry strip.
- **Publication authority**
  - The desktop reads BranchFS delivery status. Selecting a candidate, completing a turn, passing checks, rewinding context and closing the Host never authorize publication.
  - The caller must present the fixed handoff to the operator and obtain explicit authorization before calling the workspace port. Its input is the approved handoff. A new preview with different content invalidates that decision. Recheck source authority, the exact patch and Host conflicts before writing.
  - Inspect conflicts and interrupted sync without retrying, discarding evidence or changing files. Show a blocking request only when an owner actually publishes one. Any repair that changes the candidate needs a new review.
- **Topology-Adaptive Delivery**
  - **Local project** — Name the applied revision or files only when the owner confirms the corresponding effect. A clean diff alone cannot establish a merge.
  - **Remote-configured repository**: Follow the repository's configured remote/PR/review workflow (push/PR/branch review commands or skills defined in the repo) without hardcoding GitHub, Codex, or any single external provider.

### 4. Keyboard-First Composer & Zero-Confirmation Host Mounts

- **Composer State Machine**:
  - **Idle**: `Enter` submits the prompt (lazy-booting if the project is unlaunched `idle`); leading `!` illuminates a `CMD` badge for direct governed command execution; `@` triggers project file/context completion; `/` opens slash command completion (including `/mount`).
  - **Running**: `Enter` queues the next prompt cleanly behind the active turn; `⌘Enter` or clicking `Steer` sends a mid-flight steering directive; a tactile `Stop (Esc)` button interrupts execution cleanly.
- **Zero-Confirmation Host Mount Chips**:
  - Pressing `⌘⇧M` (`mod+shift+m`) or typing `/mount` opens a fuzzy folder picker; dragging a folder directly onto the Composer uses the same candidate pipeline.
  - Selecting or dropping a folder immediately attaches a **Mount Chip** above the Composer input defaulting to `RO` (`Read-Only`). Clicking the chip or pressing `Tab` while focused toggles `RO` ↔ `RW`.
  - No secondary "Are you sure you want to mount this folder?" modal interrupts flow; the explicit user gesture of picking/dropping the folder and toggling `RO`/`RW` supplies the native Host authorization submitted through Host Mount Service without leaking raw Host paths into AgentFS JSON.

## Risks / Trade-offs

- **Lazy-boot latency on first prompt (`starting...` → `running`)** → Pre-populate Root Stage from read-only Ledger/rollout projections and queue the submitted prompt in-flight so the user never loses typing momentum.
- **Narrow viewport squeeze in `RackLayout::Side` (`<1100px`)** → Float or auto-close the pulled-out `Side` recessed bay when unpinned so Stage never crushes below usable reading width; `RackLayout::Top` remains default to preserve full-width Stage at any window width.
- **Fallback from APFS `clonefile(2)` / `FICLONE` to `git worktree`** → Surface the exact backing (`APFS clonefile`, `FICLONE`, `git worktree`) in Machine Telemetry so behavior remains inspectable without polluting top-level isolation controls with Git jargon.
- **Zero-confirmation Mount Chips increasing accidental write exposure** → Enforce `RO` as the strict initial default on every chip and require explicit chip interaction (`click` or `Tab`) to elevate to `RW`, backed by Host Mount Service grants.
- **Autonomous conflict resolution loops** → Cap autonomous fix/re-verify attempts by turn/budget/policy limits before yielding to `Needs You` with full diff/conflict evidence.
- **Removed `/proc` tab discoverability** → Expose live child processes alongside `Root` and Workstreams inside the Split-Drawer Recessed Bay (`⌘E` / active blade / `N WS ▾`) and as clickable Inline Live Process Receipt Cards in `Chat`, plus `Terminal ↗` (`alan attach`) for deep inspection.
