# Design: Professional Agent Workbench Polish (`apps/alan-gui/`)

> **ADR-0068 scope** · This change owns appearance, navigation and attention.
> The original workbench milestones below record earlier designs. The current delta
> supersedes conflicting layout, version and execution assumptions. Checked tasks
> alone do not establish delivery. See [verification](verification.md) for the merged work and its limits.

## Context

See `proposal.md`. The audit screenshots and findings are summarized there; this document fixes
the target design so implementation and review share one reference. Everything here is a
presentation-layer decision inside the aP client: no runtime contract changes.

## Principles

1. **Instrument, not toy.** Credibility comes from typography, alignment, density and restraint,
   never from simulated materials.
2. **One place per fact.** Every piece of state has one canonical home on screen.
3. **The accent means "act here".** The single accent color marks the primary action, the current
   selection and things that need the user; everything else is neutral.
4. **Machine data looks like machine data.** Monospace with tabular numerals for paths, PIDs,
   token counts, costs, durations, commands and diffs; SF Pro for everything humans read.
5. **Honest state.** Labels come from observed aP state; nothing is decorated, inferred or
   duplicated.

## Design tokens

Owned by `components.rs`. No view module hard-codes sizes, radii or colors outside these.

| Token | Values |
| --- | --- |
| Type scale (`type_*`) | `caption` 11 / 15, `small` 12 / 17, `body` 13 / 19, `title` 15 / 21 semibold, `display` 20 / 26 semibold |
| Mono | `mono` 12 / 17 tabular; `mono_small` 11 / 15 tabular |
| Section label | 11px semibold, sentence case, `faint`; uppercase only for the three sidebar group headings |
| Spacing | 4px grid: 4, 8, 12, 16, 24, 32 |
| Radius | `R_SM` 5 (buttons, segments, chips, inputs, sidebar rows), `R_MD` 8 (cards, panels, composer, dialogs) |
| Control heights | 24 (compact), 28 (default), 32 (prominent) |
| Status dot | 8px (sidebar, tables), 6px (inline text) |

Colors (light / dark):

| Role | Light | Dark |
| --- | --- | --- |
| window | `#f7f7f8` | `#161618` |
| sidebar | `#efeff1` | `#1c1c1f` |
| surface (cards, composer) | `#ffffff` | `#202023` |
| well (inset rows, code) | `#f1f1f3` | `#18181b` |
| line / line-strong | `#0000001a` / `#0000002b` | `#ffffff14` / `#ffffff24` |
| text / muted / faint | `#18181b` / `#5c5c66` / `#8e8e98` | `#ededf0` / `#a1a1aa` / `#71717a` |
| accent | `#2f5bea` | `#5b82ff` |
| running / attention / danger | `#16a34a` / `#d97706` / `#dc2626` | `#22c55e` / `#f59e0b` / `#ef4444` |

Status semantics are fixed: `running` green, `needs you` accent-orange (`attention`),
`starting` attention, `disconnected` / `unavailable` / `error` danger, `idle` / `exited` /
`unknown` faint. Read Machine activity and pending requests for each Agent. A running
Process can be waiting for input. Its parent can be idle at the same time.

Elevation: cards use a 1px line only; floating layers (palette, dialogs, popovers) use one soft
shadow. No inset highlights or specular chamfers.

## Theme

`ThemeMode` gains `System` (default). `System` resolves through `nsh_core::dark()` reactively, so
the app follows macOS appearance changes live. `Light` / `Dark` force an appearance. The choice
lives in `Settings › General › Appearance`, the palette (`Theme: System / Light / Dark`) and
`⌘⇧L` (cycles). Saved preferences from older builds map `light` / `dark` as before; unknown or
legacy `style` / `rack_layout` keys are ignored.

## Layout

```text
┌ traffic lights │ project ▸ agent   ● running        Chat Tape · Inspector  ⌘K ┐  topbar 40
├────────────────┴──────────────────────────────────────────────────────────────┤
│ Needs You bar (only when something is blocking)                                │
├──────────────┬───────────────────────────────────────────────┬────────────────┤
│ Sidebar 248  │ Stage (reading column max 760, centered)      │ Inspector 320  │
│ PROJECTS   + │                                               │ Context Usage  │
│ ● alan     2 │                                               │ Files          │
│   ◦ Root     │                                               │                │
│   ◦ ws-a     │                                               │                │
│   ◦ #12 sub  │                                               │                │
│   + New ws   │ ┌ Composer ──────────────────────────────────┐ │                │
│ ● cadio      │ │ input                                      │ │                │
│ TERMINALS    │ │ ＋ Mount  Governed ▾  ctx 12% · 48k · $0.31 │ │                │
│ QUICK CHAT   │ └────────────────────────────────────────────┘ │                │
└──────────────┴───────────────────────────────────────────────┴────────────────┘
```

- **Topbar.** Left: `Alan` wordmark (click or `⌘0` = Activity home, agent control
  `alan.stage.home`), then breadcrumb `project ▸ agent`
  (agent only when not Root) with an optional `terminal` tag for externally owned sessions.
  Next to it one status chip using the shared status vocabulary. Right: `Chat | Tape` segmented
  control (plus `Changes ✕` when open), `Stop` when running, `Continue` when the queue is paused,
  `Inspector` toggle, `⌘K`. Settings is reached through `⌘,`, the app menu and the palette.
- **Sidebar.** Source list, collapsible with `⌘E` (`alan.rack.bay_open` keeps meaning "agent list
  of the active project is expanded"; sidebar visibility itself is `⌘⇧E`). Groups: `Projects`
  (with `+` to open a folder), `Terminal sessions` (only when external instances exist),
  `Quick Chat`. A project row shows a status dot, the name, a needs-you count and an unread inbox
  count. The active project expands inline into `Root`, Workstreams (name, isolation tag, cron
  marker, state) and live child Processes (`title`, `#pid`, state) with an advanced
  `New workstream` action for explicit naming. Normal New opens a blank view. `⌘1–9` select projects; arrow keys move through
  rows via `RovingFocus`.
- **Stage.** No separate stage header: the breadcrumb lives in the topbar. Reading column is
  centered with a 760px max width. The empty state of a project shows the project name, path,
  workstream / inbox summary and three starter prompts as compact list rows.
- **Activity home.** A table of projects and attached sessions: status dot + name, state word,
  current activity (latest plan step or last assistant line), needs-you count, session tokens and
  cost (when attached), path. Rows open the project. Header actions: `Open Project…`,
  `Quick Chat`, `Rescan`. When nothing is bound, a single concise onboarding block replaces the
  table.
- **Inspector.** Collapsed by default, 320px, `⌘I` / `⌘\`. Tabs `Context`, `Usage`, `Files`.
  `Context`: host mounts with policy, staged mount chips, memory stores, cron inbox. `Usage`:
  session tokens (input / cached / output / reasoning), cost, context window bar, budget rows
  (`elapsed / limit`, `tool calls / limit`, `model calls / limit`) as tabular text with a thin bar,
  LLM connections. `Files`: unchanged namespace browser.
- **Composer.** Mount chips row only when chips exist. Footer: `Mount` button, trust posture menu
  (`Governed` / `Smart` / `Trusted`; editable only before the session starts, otherwise read-only
  with "applies to new sessions"), live readout `ctx N% · tokens · $cost`, and keyboard hints
  rendered with the shared `kbd` component.
- **Settings.** Sidebar sections `General`, `Connections & Routing`, `MCP Servers`,
  `Skills & Packages`, `Memory`; opens on `General`. General groups: `Appearance` (Theme),
  `New projects` (Session mode, Trust posture), `Command line` (bundled CLI, PATH link).

## Removed surfaces

`hardware.rs`, `desk.rs`, the click-sound and haptic paths of `tactile.rs` (motion helpers stay),
the woodcut illustration on the home canvas (`rabbit.rgba`), the unused bundled Go / League
Gothic fonts, `RackLayout`, `StyleEdition`, Pin, notches,
`BayPalette`, OLED / fader / swatch / grille primitives and the related CLI flags, preferences and
agent controls listed in the proposal.

## Avatars

Agent avatars become a quiet 16–20px geometric mark: Root is a ring, workers are a rounded square
with a deterministic hue from the agent path; a state dot sits at the corner. No faces, no
mood animation.

## Correctness fixes

- `state_text` drives every surface through one `StatusWord` mapping; `Ready` disappears.
- Handoff Receipt requires at least one user message in the focused session in addition to the
  existing completed-work checks (extends the Quick Chat fix from #1242 to every session).
- Project name appears once (breadcrumb) on project screens.

## Deferred

Live connection switching (no runtime control) and global conversation history (architecture
rule) — see proposal Non-Goals.

## Verification

- `cargo test --offline --locked`, `cargo clippy --offline --all-targets -- -D warnings` and
  `cargo fmt --check` in `apps/alan-gui/`.
- Unit tests: theme resolution (`System` follows appearance), status word mapping, type-scale
  guard (every literal `text_size` in a view is one of the five scale sizes), Handoff
  suppression for sessions without user messages, Activity rows, Inspector tab wire values,
  removed control ids absent from Channel B.
- Manual screenshots of home, project, inspector tabs and settings in light and dark.
