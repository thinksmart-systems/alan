# Alan.app — Alan9 Workbench (nsh 0.8.0)

A pure-Rust NSH 0.8.0 macOS workbench for running Alan agents across several projects at once. It
projects runtime state over aP only, follows macOS appearance, and keeps every fact in one place:
a source-list sidebar, a centered reading stage, and a collapsible Inspector. See the
[professional workbench design](../../openspec/changes/polish-alan-gui-pro-workbench/design.md)
for tokens, layout and copy rules.

## Layout

| Zone | Behavior |
| --- | --- |
| **Topbar** | `Alan` (Activity home, `⌘0`), breadcrumb `project › agent`, one status chip (`idle`, `starting`, `running`, `needs you`, `disconnected`, `error`), `Chat \| Tape`, `Stop` / `Continue`, `Inspector`, `Search ⌘K`. |
| **Sidebar** (`⌘⇧E`) | Projects with status dot, needs-you and unread counts. The active project expands (`⌘E`) into `Root`, Workstreams (isolation, `cron`), live subagents (`#pid`) and `New workstream`. `Terminal sessions` appears only when external instances exist. Footer: `Quick Chat`, `Settings ⌘,`. |
| **Activity home** | With nothing focused: every project and attached session with status, current activity, needs-you count, session tokens and cost. First run shows a short onboarding block. |
| **Needs You bar** (`⌘J`) | Appears only while a decision is blocking: cycle, `Approve` / `Deny`, `Inspect`, `Jump ↗`. |
| **Stage** | `Chat` (narrative, collapsed read summaries, subagent rows, Handoff Receipts after user-initiated work), `Tape` (`⌘T`, checkpoints and rollback), `Changes` (`⌘D`). |
| **Composer** | `↩` send, `⇧↩` newline; while running `↩` queues, `⌘↩` steers, `Esc` stops. Footer: `Mount` (`⌘⇧M`, RO by default, `Tab` toggles RW), trust posture (editable before a session starts), live `ctx % · tokens · cost`. |
| **Inspector** (`⌘I`) | `Context` (host mounts, memory, inbox), `Usage` (tokens, cost, context window, budget limits, model connections), `Files` (namespace browser, `Mount in Finder`). |

Confirmations answer `{"choice":"<option>"}`; single-question forms answer `{"<id>": <value>}`; free-text yields answer plain text.

## `nsh-ui-sdk` Automation & Dual-Tier IPC (`nsh-agent/0.3`)

`Alan.app` embeds a single `nsh-ui-sdk v0.9.0` `AgentRegistry` (`use_agent_root()`, Headless Parts, `AgentLayerStack`, `RovingFocus`) and binds two isolated `0o600` Unix domain sockets inside a `0o700` per-user runtime directory (`~/Library/Application Support/alan/` on macOS):

- **Channel A (`control.sock` + `app.json`)** — Host-trusted `nsh-agent/0.3` automation surface (`ping`, `snapshot`, `query`, `act`, `observe`/`unobserve`), same-UID peer verification, `alan.session.focus` (`ADR-0066` `runtime_dir` / `agent_path` / `boot_id` / `link_state` discovery), two-phase HMAC `confirmToken` (`fail_closed_confirm_policy()`) on kernel/privilege mutations (`alan.yield.*`, `alan.stage.rollback`, `alan.composer.submit`, `alan.mount.*`, `alan.settings.posture`, `alan.settings.mcp`), and `REDACTED` secret masking.
- **Channel B (`viewport.sock`)** — Presentation-only choke point (`dispatch_viewport_ipc_request`) strictly allowlisted to read-only `alan.session.focus` and `alan.viewport.*` controls (`AllowDecision::Deny` for all privileged actions; never mounts `control.sock` inside agent sandboxes).
- **Environment overrides**:
  - `ALAN_GUI_CONTROL_IPC=0` — disable binding both Channel A and Channel B IPC listeners.
  - `ALAN_GUI_CONTROL_SOCKET=<path>` — override Channel A `control.sock` path (companion `app.json` is written beside it).
  - `ALAN_GUI_VIEWPORT_SOCKET=<path>` — override Channel B `viewport.sock` path.

See [Integrate `nsh-ui-sdk v0.9.0` Design](../../openspec/changes/integrate-alan-gui-nsh-ui-sdk/design.md) for the complete architecture, capability matrix, and security invariants.

## Build, Verify & CLI Flags

From `apps/alan-gui/` (standalone Cargo workspace; links `alan-ap`, `alan-shell`, and `alan-agent-protocol` by path):

```sh
cargo test --offline --locked
cargo clippy --offline --all-targets -- -D warnings
CARGO_NET_OFFLINE=true nsh check
cargo run --offline                       # launch workbench window
cargo run --offline -- --probe            # headless projection of listed instances
cargo run --offline --example live_smoke -- "<prompt>" [answer]   # live write smoke (costs tokens)
```

Supported CLI launch flags:

- `--open <project-dir>` — open or bind a project directory on launch
- `--attach <runtime-dir>` — attach directly to a running runtime directory
- `--stage <conversation|tape|changes>` — initial stage view
- `--drawer <context|usage|files|closed>` — initial Inspector tab
- `--settings <general|routing|mcp|skills|memory>` — open Settings on launch
- `--theme <system|light|dark>` — appearance (`system` follows macOS)
- `--probe [runtime-dir]` — print headless aP projection without opening a window

## Keyboard Shortcuts

- `⌘K` — command palette (`Esc` closes)
- `⌘0` — Activity home
- `⌘1–9` — switch project (or terminal session)
- `⌘E` — expand or collapse the active project's agents
- `⌘⇧E` — show or hide the sidebar
- `⌘O` — open a project folder
- `⌘⇧M` — mount a host folder (`RO` by default)
- `⌘I` or `⌘\` — toggle the Inspector
- `⌘T` / `⌘D` — toggle `Tape` / `Changes`
- `⌘.` — stop the focused run
- `⌘J` — next decision waiting for you
- `⌘⇧C` — copy the `alan attach` command for the focused agent
- `⌘⇧L` — cycle appearance (`System` → `Light` → `Dark`)
- `⌘R` — rescan projects and terminal sessions
- `⌘,` — Settings
- `Esc` — close the top overlay, or return to `Chat`
