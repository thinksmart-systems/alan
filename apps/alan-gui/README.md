# Alan desktop for macOS

The Rust NSH 0.10 desktop displays multiple Alan instances on one horizontally scrolling strip. Each Agent window addresses one boot and one AgentFS path over aP. The focused window owns input and decisions. Background windows show a live preview. Click a preview or its Dock miniature to focus it.

## Layout

| Zone | Behavior |
| --- | --- |
| **System bar** | The centered Alan menu holds New chat, Open project, Quick Open, Namespace (⇧⌘B), history, window commands, appearance and Settings. Agents Monitor on the left shows pending decisions and running Agents together. Background requests float below it. Dismissing a notification leaves the request pending. The gear on the right and ⌘, reveal the same Settings tile. General → Look & Feel offers System, White, Klein and Black, window spacing, density and title bar controls. Compact uses a 4 pt automatic gap. In a focused Namespace file, click a line number and Shift-click another to select a range. Ask Alan (⌘↩) adds an editable reference to the originating chat without sending. Use the adjacent chevron to choose a live Agent with a matching mount in this instance or start a new draft. A new conversation may need its own access. |
| **Window tag** | Drag the leading icon to reorder or the right edge to resize. One window fills the strip, two share it and more extend it horizontally. Use ⇧⌘F to fill or restore the width and ⌥[ or ⌥] to step between windows. Alan → Window can reset widths or hide a window. Close (⇧⌘W) closes only the view. |
| **Dock** | The magnifier (⌘K) groups pending decisions, Agents and other windows, projects and sessions ahead of commands. Arrow keys skip headings. Enter opens the highlighted result. Type to include the current window. The Dock is the only horizontal scroll indicator for the desktop. Its outline spans the track when all windows fit. Drag it or scroll horizontally when they extend past the edge. Hover over an unlabelled thumbnail for its title, project, path and boot ID. The monitor glyph hides or restores the desktop. |
| **New conversations** | New chat (⌘N) keeps the current project and starts a fresh conversation on first send. ⇧⌘N opens the same draft without a project. Unbound conversations use a temporary workspace. Quick Open → Delegate asks the current bound project for a read-only background child via `/mnt/work/new`. Open it from the Activity Shelf while running or through Quick Open. Quick Open → New instance starts an independent governed Root. Alan → Open project chooses a folder. With a project selected, use Quick Open → New workstream for a named scope, persistence and isolation. Unbind via ⌘I → Context → Remove Project without deleting files. |
| **Namespace** | Browse the file tree and preview bounded file contents. An attached Agent directory offers Open Agent chat, Tape and Context for that exact boot and process. Session history filters the current project's catalog by goal, date, status or ID. Select a result and confirm to continue in a new instance. |
| **Needs You bar** (`⌘J`) | Appears only while a decision is blocking: cycle, `Approve` / `Deny`, `Inspect`, `Jump ↗`. |
| **Stage** | `Chat` (narrative, collapsed read summaries, Handoff Receipts after user-initiated work), `Tape` (`⌘T`, checkpoints and rollback). |
| **Diff** | `⌘D`, `/diff`, and Quick Open open one tile per Host for `/mnt/branch`. A completion receipt offers View project changes when the Host reports changes. This shows the current project diff, which can include other turns. Esc returns to the Agent. |
| **Composer** | ↩ sends, ⇧↩ inserts a newline. During a run an empty draft shows Stop. Type a message to replace it with a send arrow (Follow up, ↩) and chevron. The chevron offers Steer (⌘↩) for the current turn and Stop without clearing the draft. Esc stops the run when no popover is open. Settings → General → Keyboard shortcuts can swap ↩ and ⌘↩ while running. The plus selects a project in a draft or mounts a folder in a live chat (`⌘⇧M`, RO by default). The connection opens model settings. A leading `!` switches to Shell and monospace input. Posture and usage share the toolbar. The Activity Shelf takes one row above it while work is active. Click the amber label for a local decision, the activity count to open a local Agent, or the controls on the right for a plan, changes, queued input and drafts. |
| **Inspector** (`⌘I`) | `Context` (host mounts, explicit Finder mount, memory, inbox), `Usage` (tokens, cost, context window, budget limits, model connections). Browse files in Namespace. |

Use Quick Open to attach a Host by boot. A new automation attachment needs
**Allow control** before it can write. During work, **Steer** adds the draft
at the next available turn boundary. **Take over** blocks further delegated
writes and pauses queued work while the active turn can finish. Use **Stop**
to interrupt it. **Hand back** restores only the original live connection.
After the turn ends, use **Resume queue** or **Discard all…** separately. Closing a tile leaves the Host
running. After a disconnect, verify the boot before attaching again.

Confirmations answer `{"choice":"<option>"}`; single-question forms answer `{"<id>": <value>}`; free-text yields answer plain text.

## `nsh-ui-sdk` Automation & Dual-Tier IPC (`nsh-agent/0.3`)

`Alan.app` embeds a single `nsh-ui-sdk` `AgentRegistry` (`use_agent_root()`, Headless Parts, `AgentLayerStack`) and binds two isolated `0o600` Unix domain sockets inside a `0o700` per-user runtime directory (`~/Library/Application Support/alan/` on macOS):

- **Channel A (`control.sock` + `app.json`)** — Same-UID inspection and presentation actions with secret masking. Read `alan.session.focus` for the runtime directory, boot, Agent path and link state. Its `view` identifies the tile and scoped path. Multiple tiles can show the same Process.
  - Navigate or edit a draft here. Use the scoped aP adapter to submit work. A GUI `confirmToken` cannot authorize execution, approval, rollback, mounting or permission changes.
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
- `⌘T` / `⌘D` — toggle `Tape` / open `Diff`
- `⌘.` — stop the focused run
- `⌘J` — next decision waiting for you
- `⌘⇧C` — copy the `alan attach` command for the live focused Agent, pinned to its concrete PID and Host boot (requires a CLI with `--boot-id` support)
- `⌘⇧L` — cycle appearance (`System` → `Light` → `Dark`)
- `⌘R` — rescan projects and terminal sessions
- `⌘,` — Settings
- `Esc` — close the top overlay, or return to `Chat`

### Welcome

Welcome opens as a separate tile on first ordinary launch when there are no
GUI preferences or saved session. Reopen it from **Alan → Welcome to Alan**.
Close Welcome to skip account setup and use local commands. A draft stays in its own tile.

Browser sign-in uses `alan login --no-default`. Welcome reads
`alan account models <account>` on demand. ChatGPT uses visible provider
priority or creation time where supplied. OpenRouter uses the account-filtered
catalog, newest first, with text and tool support. A listed model may still
require quota or additional access. **Save & continue** writes the default
role for new chats without submitting a prompt.
