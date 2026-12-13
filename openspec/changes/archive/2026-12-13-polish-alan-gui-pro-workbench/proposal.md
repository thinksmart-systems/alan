# Proposal: Polish Alan.app into a professional agent workbench

> **ADR-0068 scope** · This change owns appearance, navigation and attention.
> The original workbench milestones below record earlier designs. The current delta
> supersedes conflicting layout, version and execution assumptions. Checked tasks
> alone do not establish delivery. See [verification](verification.md) for the merged work and its limits.

## Why

`Alan.app` (`apps/alan-gui/`) targets professional users who run several agents across several
projects at once. A design audit of the shipped GUI (December 2026) found that the visual
language works against that audience:

- Decoration outweighs information. A rotary theme knob sits in the topbar, projects live in an
  Eurorack-style rack with screws, LEDs and a machined notch, budgets render as fader meters and
  again as an OLED readout, Settings shows a speaker grille and finish swatches, the background is
  a procedurally generated brushed-aluminium texture, every control plays a synthesized click,
  and a woodcut mascot occupies the centre of the home canvas.
- Typography is small and fragmented: 13 font sizes, 51 call sites at or below 10.5px, all-caps
  tracked labels everywhere, and the default `Field` edition renders all chrome (buttons,
  navigation, menus) in monospace.
- Copy mixes internal vocabulary (`BAY 01`, `CTRL`, `0 WS · 0 PROC`, `TLS/REQ/CTX`,
  `POOL system1-fallback`, `Field Silver`) with casual phrasing ("What are we working on?") and
  engineering self-description ("18ms acoustic switch click").
- Two editions × two themes × two rack layouts produce eight visual combinations; none is
  finished to a professional standard and the code is threaded with edition branches.
- State and layout contradict themselves: the topbar says `Ready` while the stage says `idle`,
  the project name appears two to four times per screen, an untouched project session shows a
  `Turn completed` Handoff Receipt, and the Inspector is a single scroll of six unrelated panels.
- The capabilities a professional needs most — a cross-project view of what every agent is doing,
  usage and cost at a glance, and fast keyboard-first control — are either missing or buried.

## What Changes

- **One design system that follows macOS appearance.** Retire the `Field` / `Swiss` editions and
  their selectors. Keep a single neutral, SF Pro–based system with one accent color, a five-step
  type scale, a 4px spacing grid and two corner radii. Monospace is reserved for machine data
  (paths, PIDs, tokens, costs, diffs, commands). Theme becomes `System` (default) / `Light` /
  `Dark` and is configured in Settings, not the topbar.
- **Remove decorative hardware and sound.** Delete the rotary knob, fader meters, OLED readouts,
  rack screws, LEDs, machined notches, speaker grille, finish swatches, aluminium textures,
  synthesized click sounds and haptics. Status uses plain 6–8px dots with consistent semantics.
  Motion keeps the existing short continuity transitions and follows macOS Reduce Motion.
- **One navigator.** Retire the `Top` rack orientation, the recessed Project Bay, `Pin`, and the
  `Top | Side` selector. A single collapsible left sidebar lists projects as a source list; the
  active project expands inline to show `Root`, Workstreams and live child Processes plus an
  inline `New Workstream` entry. External terminal sessions and Quick Chat get their own sections.
- **Activity home.** With no project selected, the home stage becomes a cross-project Activity
  overview: every project and attached session with status, needs-you count, current work,
  session tokens and cost, plus Open Project / Quick Chat actions. The mascot illustration leaves
  the canvas (it remains the app icon).
- **Honest, deduplicated state.** One status vocabulary (`idle`, `starting`, `running`,
  `needs you`, `disconnected`, `error`, `exited`, `unavailable`, `unknown`) across the desktop.
  Show the focus breadcrumb with a single status chip in the topbar. Remove the duplicate
  stage header. Render Handoff Receipts only after user-initiated work in that session.
- **Structured Inspector.** Three tabs: `Context` (host mounts, memory, cron inbox), `Usage`
  (tokens, cost, context window, budget limits as plain tabular rows, LLM connections) and
  `Files`. Budget data renders once.
- **Composer as the control surface.** Mount chips appear only when staged; mount, trust posture
  and shortcut hints live in a compact footer together with live context / token / cost readouts.
  Trust posture is selectable for sessions that have not started yet and shown read-only (with
  the reason) for running sessions.
- **Plain product copy.** Replace internal jargon and casual phrasing with short, precise labels;
  Settings descriptions explain decisions, not implementation details. Settings opens on
  `General` (appearance, launch defaults, CLI) with sound and motion rows removed.
- **Agent control surface updates.** Remove `alan.rack.layout`, `alan.rack.bay_pinned`,
  `alan.settings.style`, `alan.settings.sound`, `alan.viewport.rack_layout` and
  `alan.viewport.bay_pinned`; rename `alan.topbar.oled` to `alan.topbar.status`;
  `alan.settings.theme` becomes a `system | light | dark` select; add `alan.stage.home`
  (Activity home); `alan.inspector.tab` accepts `context`, `usage`,
  `files`; `alan.rack.bay_open` now means "active project's agent list is expanded". Remove the
  `--style`, `--rack` and `--rack-bay` launch flags.

## Non-Goals / Deferred

- **Live model switching from the Composer** is deferred: the runtime exposes no `machine/ctl`
  command to change a running session's connection profile. The Composer and `Usage` tab show the
  effective connection read-only.
- **A global conversation history** is intentionally not introduced: Alan avoids globally
  addressable Thread / Conversation objects. Workstreams, Tape checkpoints and the Cron Inbox
  remain the history surfaces, now visible in the navigator and Activity home.
- No embedded terminal, code editor or graph view (unchanged).

## Superseded and Folded Work

This change supersedes, in `refine-alan-gui-workbench-ux`, the dual-orientation Project Rack,
split-drawer Recessed Bay, `Pin`, topbar `Top | Side` / `Field | Swiss` / `Light | Dark` controls
and the isomorphic `Field` / `Swiss` material requirement; and, in
`integrate-alan-gui-nsh-ui-sdk`, the requirement to preserve `Field` / `Swiss` visual parity and
`hardware.rs` Canvas primitives. Those deltas are amended to point here. The aP-only boundary,
Root-First lazy boot, Needs You Yield bar, Stage views, isolation semantics, Mount Chips and the
Dual-Tier IPC security model are unchanged.

## Impact

- Code: `apps/alan-gui/src/` — `components.rs`, `lib.rs`, `rail.rs`, `canvas.rs`, `inspector.rs`,
  `settings/*`, `state.rs`, `prefs.rs`, `agent_bridge*.rs`, `control_ipc*.rs`, `palette.rs`,
  `tape_view.rs`, `changes_view.rs`, `avatar.rs`, `tactile.rs`, `main.rs`; deletes `hardware.rs`
  and `desk.rs`.
- Docs: `apps/alan-gui/README.md`.
- No runtime, Kernel, aP or CLI behavior changes.
