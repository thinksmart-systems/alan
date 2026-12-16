# Alan desktop for macOS

The Rust NSH 0.9 desktop displays multiple Alan instances on one horizontally scrolling strip. Each Agent window addresses one boot and one AgentFS path over aP. The focused window owns input and decisions. Background windows show a live preview. Click a preview or its Dock miniature to focus it.

## Layout

| Zone | Behavior |
| --- | --- |
| **System bar** | Alan opens Quick Open, Settings and appearance. New opens drafts, projects and delegation. Namespace opens the file browser. A single activity indicator prioritizes background decisions. Hover for counts. One window fills the strip. Two share its width. More windows extend it horizontally. Window → Fit windows resets custom widths. |
| **Window tag** | Drag the square to reorder or drag the right edge to resize. Fill uses the full viewport and Fit restores the previous width. Click the path to inspect it. Window → Hide window keeps a thumbnail and Close closes only the view. Both leave the Agent running. |
| **Dock** | The magnifier (⌘K) groups pending decisions, Agents and other windows, projects and sessions ahead of commands. Arrow keys skip headings. Enter opens the highlighted result. Type to include the current window. Drag the blue viewport or scroll horizontally. Hover over an unlabelled thumbnail for its title, project, path and boot ID. The monitor glyph hides or restores the desktop. |
| **New** | New chat (⌘N) keeps the current project and starts a fresh conversation on first send. ⇧⌘N opens the same draft without a project. Unbound conversations use a temporary workspace. Delegate asks the current bound project for a read-only background child via `/mnt/work/new`. Open it from the live receipt or Quick Open. New instance starts an independent governed Root. Open project chooses a folder. With a project selected, use Quick Open → New workstream for a named scope, persistence and isolation. Unbind via ⌘I → Context → Remove Project without deleting files. |
| **Namespace** | Browse the file tree and preview bounded file contents. An attached Agent directory offers Open Agent chat, Tape and Context for that exact boot and process. Session history filters the current project's catalog by goal, date, status or ID. Select a result and confirm to continue in a new instance. |
| **Needs You bar** (`⌘J`) | Appears only while a decision is blocking: cycle, `Approve` / `Deny`, `Inspect`, `Jump ↗`. |
| **Stage** | `Chat` (narrative, collapsed read summaries, subagent rows, Handoff Receipts after user-initiated work), `Tape` (`⌘T`, checkpoints and rollback), `Changes` (`⌘D`). |
| **Composer** | `↩` send, `⇧↩` newline; while running `↩` queues, `⌘↩` steers, `Esc` stops. The square arrow sends. During a run it becomes Stop. Type to expose Queue and Steer. The plus selects a project in a draft or mounts a folder in a live chat (`⌘⇧M`, RO by default). The connection opens model settings. A leading `!` switches to Shell and monospace input. Posture and available usage appear below. |
| **Inspector** (`⌘I`) | `Context` (host mounts, explicit Finder mount, memory, inbox), `Usage` (tokens, cost, context window, budget limits, model connections). Browse files in Namespace. |

Confirmations answer `{"choice":"<option>"}`; single-question forms answer `{"<id>": <value>}`; free-text yields answer plain text.

## `nsh-ui-sdk` Automation & Dual-Tier IPC (`nsh-agent/0.3`)

`Alan.app` embeds a single `nsh-ui-sdk` `AgentRegistry` (`use_agent_root()`, Headless Parts, `AgentLayerStack`) and binds two isolated `0o600` Unix domain sockets inside a `0o700` per-user runtime directory (`~/Library/Application Support/alan/` on macOS):

- **Channel A (`control.sock` + `app.json`)** — Host-trusted `nsh-agent/0.3` automation surface (`ping`, `snapshot`, `query`, `act`, `observe`/`unobserve`), same-UID peer verification, `alan.session.focus` (`ADR-0066` `runtime_dir` / `agent_path` / `boot_id` / `link_state` discovery), two-phase HMAC `confirmToken` (`fail_closed_confirm_policy()`) on kernel/privilege mutations (`alan.yield.*`, `alan.stage.rollback`, `alan.composer.submit`, `alan.mount.*`, `alan.settings.posture`, `alan.settings.mcp`), and `REDACTED` secret masking.
  - Read `alan.session.focus.view` for the active tile, view kind and scoped path. Two tiles may share one Process. A Namespace tile retains the separately selected Agent.
  - For `alan.stage.rollback`, include `instance_key` (the boot ID), concrete `agent`, `tape_revision` from the focus snapshot and exactly one of `frame` or `turns`. Echo the same arguments with the confirmation token. A changed Tape requires a new preview and confirmation.
- **Channel B (`viewport.sock`)** — Presentation-only choke point (`dispatch_viewport_ipc_request`) strictly allowlisted to read-only `alan.session.focus` and `alan.viewport.*` controls (`AllowDecision::Deny` for all privileged actions; never mounts `control.sock` inside agent sandboxes).
  - Press `alan.viewport.namespace_location` with the previously observed Namespace `view` from `alan.session.focus`. The open tile, boot and loaded path must still match. This only scrolls to the existing tile and selects it. It cannot open another path or switch the selected Process.
- **Environment overrides**:
  - `ALAN_GUI_CONTROL_IPC=0` — disable binding both Channel A and Channel B IPC listeners.
  - `ALAN_GUI_CONTROL_SOCKET=<path>` — override Channel A `control.sock` path (companion `app.json` is written beside it).
  - `ALAN_GUI_VIEWPORT_SOCKET=<path>` — override Channel B `viewport.sock` path.

See [Desktop automation contract](../../openspec/specs/alan-gui-nsh-ui-sdk/spec.md) for the complete architecture, capability matrix, and security invariants.

## Build, Verify & CLI Flags

From `apps/alan-gui/` (standalone Cargo workspace; links `alan-ap`, `alan-shell`, and `alan-agent-protocol` by path):

```sh
cargo test --offline --locked
cargo clippy --offline --all-targets -- -D warnings
CARGO_NET_OFFLINE=true nsh check
cargo run --offline                       # launch workbench window
cargo run --offline -- --probe            # headless projection of listed instances
# Select the runtime, full boot ID and concrete Agent from the same session.
cargo run --offline --example live_smoke -- "$runtime" "$boot" "$agent" send "<prompt>"  # may cost tokens
# Inspect the pending request before answering. Avoid passing secrets on the command line.
cargo run --offline --example live_smoke -- "$runtime" "$boot" "$agent" answer "$request_id" "<answer>"
```

Supported CLI launch flags:

- `--open <project-dir>` — open or bind a project directory on launch
- `--attach <runtime-dir>` — attach directly to a running runtime directory
- `--stage <conversation|tape|changes>` — initial stage view
- `--drawer <context|usage|closed>` — initial Inspector tab
- `--settings <general|routing|mcp|skills|memory>` — open Settings on launch
- `--theme <system|light|dark>` — appearance (`system` follows macOS)
- `--probe [runtime-dir]` — print headless aP projection without opening a window

Recovery requires a running managed project and an attributed rollout. Legacy entries recorded only against the shared namespace root cannot be safely attributed. Additional mount grants are not forwarded. The source instance and global resume pointer remain unchanged.

## Keyboard Shortcuts

- `⌘N` — New blank view in the current environment. No Agent or Host starts on open.
- `⌥[` / `⌥]` — focus the previous or next visible window

- `⌘K` — command palette (`Esc` closes)
- `⌘0` — show or restore the desktop without closing any tiles
- `⌘1–9` — switch project (or terminal session)
- `⌘E` — search Agents in Quick Open
- `⌘⇧E` — find projects and sessions in Quick Open
- `⌘O` — open a project folder
- `⌘⇧M` — mount a host folder (`RO` by default)
- `⌘I` or `⌘\` — toggle the Inspector
- `⌘T` / `⌘D` — toggle `Tape` / `Changes`
- `⌘.` — stop the focused run
- `⌘J` — next decision waiting for you
- `⌘⇧C` — copy the `alan attach` command for the live focused Agent, pinned to its concrete PID and Host boot (requires a CLI with `--boot-id` support)
- `⌘⇧L` — cycle appearance (`System` → `Light` → `Dark`)
- `⌘R` — rescan projects and terminal sessions
- `⌘,` — Settings
- `Esc` — close the top overlay, or return to `Chat`
