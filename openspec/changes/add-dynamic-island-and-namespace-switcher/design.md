# Design: Dynamic Island, Top-Left Namespace Switcher, and Contextual Files Ask Alan

## Context

See `proposal.md` for user-facing motivation. In `apps/alan-gui`, the System Bar (`desktop/menu.rs`), live Agent supervision (`desktop/agents_monitor.rs`), background Yield triage (`shell_controls.rs`), Workstation pill (`settings/workstation.rs`), and file selection referencing (`desktop/menu.rs` + `desktop/namespace.rs`) evolved independently:

- The 40 pt System Bar currently places `agents_monitor_capsule` and `selection` (`Ask Alan`) on the left, an absolutely positioned `Alan` wordmark in the center, and `Primary Browser Bridge`, `Local VM`, `Companion /mnt/term`, `Update`, `Settings`, and `Clock` on the right.
- `shell_controls::yield_notification` floats at `left(monitor_left())`, covering the first workspace tile's title bar and content whenever a background Yield arrives.
- `agents_monitor` opens as a separate centered modal disconnected from the System Bar control and separate from the floating Yield card.
- `apps/alan-gui` must remain a standalone crate outside the root Rust workspace linking only `alan-ap`, `alan-shell`, and `alan-agent-protocol`, with zero private databases, a strict 1,000-line per-file Rust source cap (`scripts/check-rust-source-size.sh`), zero production `.unwrap()`, reactive `Light` / `Dark` / `Klein Blue` theming (`desktop/look.rs`), macOS Reduce Motion compliance, and full `nsh-agent/0.3` semantic control parity (`agent_bridge.rs`).

## Goals / Non-Goals

**Goals:**
- Provide a clean three-zone 40 pt System Bar with dual window-drag spacers, a top-left Namespace Switcher (Model A), a centered Swiss Plan 9 `Alan` Dynamic Island, and a decluttered right zone retaining only persistent safety boundaries and system utilities.
- Retire all duplicated chrome paths first (`menu::agents_monitor_capsule`, `menu::selection`, `shell_controls::yield_notification`, centered `Agents Monitor` modal chrome, and `settings::workstation::render_top_bar_pill`) while shrinking existing files near the 1,000-line limit.
- Project all Namespace Switcher and Dynamic Island state solely from existing `Store` signals (`instances`, `workstation`, `remote`, `projects`, `desktop.board`) with zero new runtime authority or wire protocol.
- Preserve every existing `nsh-agent/0.3` control identifier (`ids::YIELD_*`, `ids::TOPBAR_STATUS`, `ids::SETTINGS_THEME`, `ids::VIEWPORT_*`), two-phase `confirmToken` boundary, and `AgentLayerStack` LIFO `Esc` cascade.

**Non-Goals:**
- No new Host Command Plane commands, `aP` extensions, or persistent scope database.
- No second full closed-project sidebar inside the Namespace Switcher popover (Quick Open remains the canonical project and history launcher).
- No simulated hardware bezel, black display notch, audio click, or haptic feedback on the Dynamic Island.
- No automatic Host booting, remote peer attachment, or Agent termination when switching Namespace scopes.

## Decisions

### 1. Three-Zone System Bar Layout and Chrome Consolidation

Replace the ad-hoc top-bar layout in `desktop/menu.rs` with three explicit zones separated by two flexible `window_drag(true)` spacers:

- **Left zone**: `desktop/scope::switcher_capsule` (Namespace Switcher).
- **Left-center spacer**: `flex_1().window_drag(true)`.
- **Center zone**: `desktop/island::bar_island` (`Alan` Dynamic Island).
- **Center-right spacer**: `flex_1().window_drag(true)`.
- **Right zone**: persistent safety-boundary indicators (`Primary Browser Bridge`, `Companion /mnt/term` with Takeover), `Update` ring, `Settings` button, and `Clock` (hidden on narrow widths `<= 620 px`).

**Retired paths:**
- `menu::agents_monitor_capsule` (replaced by the Dynamic Island status wing).
- `menu::selection` top-bar `Ask Alan` control (moved into `desktop/namespace/floating_ask.rs`).
- `shell_controls::yield_notification` top-left floating card (merged into `desktop/island::island_overlay` Mode A).
- Disconnected centered `Agents Monitor` modal frame (merged into `desktop/island::island_overlay` Mode B).
- `settings::workstation::render_top_bar_pill` (absorbed into the Namespace Switcher's `Local VM · default` row).

*Alternative considered*: Leaving `Agents Monitor` on the left and adding a second switcher beside it. Rejected because it keeps top-left crowding, leaves the Yield card colliding with the first tile, and fails to absorb the `Local VM` pill.

### 2. Top-Left Namespace Switcher (Model A — `desktop/scope.rs`)

Introduce a pure, unit-testable scope model in `desktop/scope.rs`:

- `HostScope`: `LocalNative`, `LocalVm`, `RemotePeer { peer_id: String, label: String }`.
- `DomainKey`: `Personal`, `Project { key: String, label: String }`, `Boot { boot_id: String, label: String }` (so externally attached terminal or ephemeral boots without a `project_key` group cleanly under their owning Host).
- `NamespaceScope` (default `All`): `All`, `Host(HostScope)`, or `Domain { host: HostScope, domain: DomainKey }`.

**Projection rules (zero backend protocol):**
- Classify each `boot_id` deterministically from existing `Store` state: `store.remote.attachments` maps attached peer boots to `RemotePeer`, `store.workstation.status.boot_id` maps the Local VM boot to `LocalVm`, and all other local boots map to `LocalNative`.
- Popover sections:
  1. `All Namespaces` with total visible window count.
  2. **Local**: `This Mac · Host-Native` (indented `Personal` + active/open projects/boots only) and `Local VM · default` (truthful `Running` / `Stopped` / `Unavailable` state with inline `Boot` or `Stop`/`Open`).
  3. **Alan Anywhere**: paired peers with truthful status dots (`Direct`, `Relay`, `Reconnecting…`, `Offline`), inline `Attach` / `Disconnect`, and indented active namespaces when attached (or a compact discoverability prompt when no peers are paired).
  4. **Footer**: `+ Pair Device…` (`SettingsTab::Remote`) and `Workstation…` (`SettingsTab::Workstation`).
- Adaptive capsule label: `All Namespaces` above `980 px` and `All` on narrower windows; when only `LocalNative` is active, omit the host prefix (`Personal` or `<project>`); for `LocalVm` or `RemotePeer`, prefix with a truthful status dot and host name (`Local VM`, `<Peer>`, or `<Peer> / <domain>`).

**Non-destructive filtering & scoped commands:**
- `tile_matches_scope` filters visible workspace tiles and Spatial Dock minimap thumbnails strictly at presentation time. Hidden tiles keep their `Store.instances`, `Desktop.drafts`, `Desktop.parked`, and `Desktop.blank_text` intact, and running Agents continue undisturbed.
- `Target::Settings`, `Target::Welcome`, and `Target::Home` always match so utility surfaces stay reachable in every scope.
- When a selected scope contains zero visible tiles, render an explicit empty-scope banner offering `New chat in <Scope>` and `Show All Namespaces`.
- In `All Namespaces`, `host_badge_for_target` renders a lightweight title-bar host badge (`Local VM` or peer label) solely on non-local-native tiles; local Host-Native tiles remain badge-free.
- `⌘N` uses `new_environment_for_scope` so scoped windows create new chats targeting the active Host/Namespace, while `All` preserves the existing Blank Draft flow with explicit target disclosure/selection. `⌘⇧B` (`Files`) targets the active Host/Namespace.
- Explicit jumps (`Jump` on a Yield, `Open` in the Island Drawer, or selecting a hidden target in Quick Open) automatically switch or widen `NamespaceScope` to include the destination tile so focus never lands off-scope.

*Alternative considered*: Hard workspace switching that suspends or closes hidden scopes. Rejected because Alan runs concurrent multi-host Workstreams and non-destructive filtering preserves mental continuity without risking draft loss.

### 3. Centered `Alan` Dynamic Island & Unified Anchored Island Drawer (`desktop/island.rs`)

Implement the Dynamic Island as a flat Swiss Plan 9 semantic capsule centered in the 40 pt System Bar using `Desktop::frame()`, `Desktop::on_frame()`, `Desktop::frame_hover()`, `ink::run`, `ink::wait`, and `Look::klein` (honoring `System` / `Light` / `Dark` / `Klein Blue` and macOS Reduce Motion, with zero black hardware notch or simulated hardware).

- **Stationary centered `Alan` wordmark (`0 pt` horizontal drift)**: use a persistent non-remounted bar layout `[left_balance_spacer] [capsule: [left_wing_slot] [Alan wordmark (57 pt, never remounted)] [right_wing_slot]] [right_balance_spacer]`, where transparent `window_drag(true)` balancing spacers (`left_balance = (right_w - left_w).max(0.0)`, `right_balance = (left_w - right_w).max(0.0)`) lock the `Alan` wordmark at exact window midpoint (`0 pt` horizontal drift) across Quiet, Running/Paused, Needs You, combined Needs You + Running, and every animation frame.
- **Global state classification (`IslandVisualState`) & graphic-first compact wings**: computed from `agents_monitor::summarize(&store.instances)` and never filtered by `NamespaceScope`, with zero verbose English text (`"1 needs you"`, `"2 running"`, `"1 paused"`) and zero chevron inside the bar capsule (full human-readable wording lives in tooltips and accessibility labels):
  - **Quiet** (`needs_you == 0 && running == 0 && held_or_paused == 0`): pure flat `Alan` wordmark with no capsule border or fill.
  - **Left wing (`needs_you > 0`)**: ultra-compact graphic wing (~32–36 pt) with an amber attention dot/halo glyph and compact tabular numeral in semibold amber.
  - **Right wing (`running > 0` or `held_or_paused > 0`)**: ultra-compact graphic wing (~32–36 pt) with a live vector activity glyph (gently animated when `!reduce_motion()`, static glyph under `reduce_motion()`, zero timers when `running == 0`) or two-bar pause glyph plus compact tabular numeral.
  - **Refined capsule chrome**: hairline neutral border (`ink::line_strong()` or soft translucent tint on Klein Blue), no harsh amber outer border, and no heavy vertical divider bars.
- **Smooth enter & exit transitions**: smoothly spring-animate wing width/opacity/scale on the persistent Island tree (`~220 ms`, reduced to subtle fade under macOS Reduce Motion) instead of hard-swapping via `dynamic(...)`. Animate both enter (spring `translateY`, `scale`, `opacity`) and exit (`~140 ms` ease-out prior to unmount) for the anchored Island Drawer and compact Yield strip, honoring Reduce Motion.
- **Split click targets**: clicking the `Alan` wordmark toggles the Alan system menu (`d.menu = Some("Alan")`) and closes the Island Drawer; clicking either status wing toggles the unified Island Drawer (`store.toggle_agents_monitor()`) and closes `d.menu`.
- **Unified Anchored Island Drawer (`island_overlay`)**: anchored directly below the Dynamic Island (`top(px(4.))`, horizontally centered, `<= 440 pt` max width clamped responsively, neutral hairline `ink::line_strong()` border, with a light transparent click-outside dismissal layer matching `scope_popover` and the `Alan` menu rather than a dark modal scrim):
  - **Mode A (Compact Floating Yield Strip)**: shown when the expanded drawer is closed and an un-dismissed background Yield exists. Preserves `[1/N]` cycling, host/domain label, inline `Approve` / `Deny` / `Inspect` / `Jump` / `Dismiss`, expandable `decision::answers` detail panel, and all existing `nsh-ui-sdk` bindings (`ids::YIELD_CURRENT`, `ids::YIELD_PREV`, `ids::YIELD_NEXT`, `ids::YIELD_INSPECT_OPEN`, `ids::YIELD_INSPECT_DETAIL`, `ids::YIELD_APPROVE`, `ids::YIELD_DENY`, `ids::YIELD_JUMP`, `ids::YIELD_ANSWER_DRAFT`). Resolving a Yield in place leaves the user's selected `NamespaceScope` unchanged.
  - **Mode B (Expanded Unified Island Drawer)**: shown when `d.agents_monitor` is open (with transparent click-outside dismissal and `AgentLayerStack` LIFO `Esc` handling). Pins an inline **Needs You** triage section at the top when pending Yields exist, followed by a single slim `34 pt` header row combining compact filter pills (`All`, `Needs you`, `Running`, plus `External` only when `summary.external > 0`) and a subtle `Scan` refresh icon button (omitting redundant title-bar and `Esc` chrome). Live Agents render as clean hairline-divided flat rows (7 px status dot, up to two concise lines showing label, mono path badge, non-local host tag only, and single truncated activity line without boilerplate) where clicking a row closes the drawer and reveals that Agent directly (eliminating per-row `Open` buttons) and the trailing side displays only a single contextual action (`Allow`, `Review`, `Take Over`, `Hand Back`) when actionable.

*Alternative considered*: Filtering Dynamic Island counts by the selected Namespace scope, or keeping verbose text wings with a 660 pt dark-scrim modal drawer. Rejected because blocking human Yields on background Hosts require global awareness, verbose asymmetric wings push the centered `Alan` wordmark off-center, and a heavy modal scrim interrupts spatial desktop continuity.

### 4. Files Rename & Contextual Floating `Ask Alan` (`desktop/namespace.rs` + `desktop/namespace/floating_ask.rs`)

- Rename user-facing references to the `⌘⇧B` tile from `Namespace` to `Files` across tile title bars (`desktop/surface.rs`), Alan menu (`desktop/menu.rs`), Quick Open (`palette.rs`), and file browser copy (`desktop/namespace.rs`), matching the existing `Files | History` tabs and eliminating naming collision with the top-left Namespace Switcher.
- Keep `desktop/namespace.rs` strictly under the 1,000-line cap by placing the contextual floating pill and destination menu anchoring in a dedicated submodule `desktop/namespace/floating_ask.rs`.
- When lines are selected in `file_preview` (click line number, Shift-click range, or error-with-lines selection), render a clamped floating pill (`Ask Alan L<range> ⌘↩ | ▾`) positioned beside the selected line/cursor within preview bounds. Clicking the pill calls `store.ask_alan()`; clicking the chevron opens `reference::destinations` anchored to the pill rather than `monitor_left()`.
- Render a quiet `Ask Alan ⌘↩` fallback button on the right side of the `file_preview` bottom status bar (`Line X · Read only`) whenever a selection is active so the action remains reachable after scrolling away.
- Keep `mod+enter`, mount readability verification, and non-redirecting draft insertion behavior intact.

### 5. Overlay Layering and `nsh-agent/0.3` Control Parity

- Register the Namespace Switcher popover and unified Island Drawer on `AgentLayerStack` in deterministic LIFO order so pressing `Esc` dismisses the topmost popover/drawer before interrupting a running Agent.
- Preserve all existing `ids::YIELD_*`, `ids::TOPBAR_STATUS`, `ids::SETTINGS_THEME`, `ids::VIEWPORT_*`, and two-phase `confirmToken` policies unchanged, and expose accessible button roles, labels, and tooltips on all new top-bar and preview controls.

## Risks / Trade-Offs

- **Narrow-window System Bar pressure** (`<= 980 px` / `<= 620 px`) when safety-boundary pills (`Primary Browser Bridge`, `Companion /mnt/term`) and an expanded Dynamic Island appear simultaneously → Mitigation: compact Namespace Switcher to `All` under `980 px`, hide Clock under `620 px`, truncate long host/domain labels cleanly, and enforce flex shrinking on spacers before crowding controls.
- **Navigation into a filtered-out scope** when clicking `Jump` in a Yield card, `Open` in the Island Drawer, or choosing a hidden window in Quick Open → Mitigation: explicit focus navigation checks `tile_matches_scope` and switches or widens `NamespaceScope` to reveal the destination tile immediately.
- **Rust source-size ratchet (`1,000`-line hard cap)** in `desktop/menu.rs`, `desktop/mod.rs`, `desktop/surface.rs`, `desktop/agents_monitor.rs`, and `desktop/namespace.rs` → Mitigation: isolate new logic in `desktop/scope.rs`, `desktop/island.rs`, and `desktop/namespace/floating_ask.rs` and remove retired top-bar/yield/modal paths so every touched large file shrinks.
- **Accidental state loss while filtering** → Mitigation: keep `NamespaceScope` strictly in the presentation filter layer (`Board` / Dock rendering) without mutating `Store.instances`, drafts, or parked messages.
