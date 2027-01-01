# Alan desktop for macOS

The Rust NSH 0.10 desktop displays multiple Alan instances on one horizontally scrolling strip. Each Agent window addresses one boot and one AgentFS path over aP. The focused window owns input and decisions. Background windows show a live preview. Click a preview or its Dock miniature to focus it.

## Layout

| Zone | Behavior |
| --- | --- |
| **System bar** | Three-zone 40 pt bar with dual drag spacers. **All Machines** filters windows and the Dock by execution location. Select this device, Local VM or an Alan Anywhere peer. Boot, Attach and Disconnect are separate controls. Hidden work keeps running. The centered **`Alan` Dynamic Island** unites the `Alan` wordmark (opening the Alan menu with New chat, Open project, Quick Open, Files `⇧⌘B`, history, window commands, appearance, and Settings) with two global shortcuts. Click the amber count for Needs you or the activity bars for Running. Switch sides to change filters or click the selected side to close. Background requests preview beneath Alan for six seconds. Hover or focus the preview to keep it open. The amber count remains until the requests are resolved. The right zone retains persistent safety boundaries (Browser Bridge, Companion `/mnt/term`), Update ring, Settings gear (`⌘,`), and Clock. General → Look & Feel offers System, White, Klein and Black, window spacing, density, and title bar controls. |
| **Window tag** | Drag the leading icon to reorder or the right edge to resize. One window fills the strip, two share it and more extend it horizontally. Use ⇧⌘F to fill or restore the width and ⌥[ or ⌥] to step between windows. Alan → Window can reset widths or hide a window. Close (⇧⌘W) closes only the view. |
| **Dock** | The magnifier (⌘K) groups pending decisions, Agents and other windows, projects and sessions ahead of commands. Arrow keys skip headings. Enter opens the highlighted result. Type to include the current window. The Dock is the only horizontal scroll indicator for the desktop. Its outline spans the track when all windows fit. Drag it or scroll horizontally when they extend past the edge. Hover over an unlabelled thumbnail for its title, project, path and boot ID. The monitor glyph hides or restores the desktop. |
| **New conversations** | New chat (⌘N) keeps the current project and starts a fresh conversation on first send. ⇧⌘N opens the same draft without a project. Unbound conversations use a temporary workspace. Quick Open → Delegate asks the current bound project for a read-only background child via `/mnt/work/new`. Open it from the Activity Shelf while running or through Quick Open. Quick Open → New instance starts an independent governed Root. Alan → Open project chooses a folder. With a project selected, use Quick Open → New workstream for a named scope, persistence and isolation. Unbind via ⌘I → Context → Remove Project without deleting files. |
| **Files** (`⇧⌘B`) | Browse the file tree and preview bounded file contents. Click a line number and Shift-click another to reveal the contextual floating **Ask Alan** pill (`⌘↩`) beside the selection (with a bottom status-bar fallback when scrolled away) and an anchored destination chevron to pick any eligible live Agent or start a new draft without sending. An attached Agent directory offers Open Agent chat, Tape, and Context for that exact boot and process. Session history filters the current project's catalog by goal, date, status or ID. Select a result and confirm to continue in a new instance. |
| **Needs you** (`⌘J`) | Review a background request under Alan. Back returns to the filtered list. Jump or ⌘J navigates to the Agent. |
| **Continue work** | Open the work in Tape or Quick Open. **Resume** continues the latest checkpoint. **Start from result** quotes the last answer into new work. **Fork Tape** offers verified read-only points by turn and local time. Choose Earlier or Later, name the new work, then give it its first task. Both branches use current files. The original keeps its later answers and approvals. |
| **Stage** | `Chat` (narrative, collapsed read summaries, Handoff Receipts after user-initiated work), `Tape` (`⌘T`, indexed frames, assignments, outcomes and rewind). Select a row for evidence. A returning line marks a recorded outcome. A violet split shows the source turn of an independent Fork. Expand grouped reads or team members in place. Open a live member’s Tape in a separate reader while keeping the current chat target. |
| **Diff** | `⌘D`, `/diff`, and Quick Open open one tile per Host for `/mnt/branch`. A completion receipt offers View project changes when the Host reports changes. This shows the current project diff, which can include other turns. Esc returns to the Agent. |
| **Composer** | ↩ sends, ⇧↩ inserts a newline. During a run the send arrow or ↩ guides the current turn. Choose Queue from the chevron or press ⌘↩ (Ctrl+Enter on Linux) to wait for the next turn. Settings → General can swap the two shortcuts. Stop stays in the chevron while typing and replaces Send when the draft is empty. Esc stops the run when no popover is open. The plus selects a project in a draft or mounts a folder in a live chat (`⌘⇧M`, RO by default). The connection opens model settings. A leading `!` switches to Shell and monospace input. Posture and usage share the toolbar. The Activity Shelf takes one row above it while work is active. Click the amber label for a local decision, the activity count to open a local Agent, or the controls on the right for a plan, changes, queued input and drafts. |
| **Inspector** (`⌘I`) | `Context` (host mounts, explicit Finder mount, memory, inbox), `Usage` (tokens, cost, context window, budget limits, model connections). Browse files in Files (`⇧⌘B`). |

In **Agents Monitor**, choose **Why?** on a row. Optionally **Pick** a
second row to see the deciding key and both sets of inputs in display order. Hover over a row in the snapshot for its
full boot ID. If the inputs change, choose **Done** and compare again.
**Definition** opens the exact Rust comparator, source digest and available
build information. Changing it requires a rebuild. **State** explains the
classification using the observations at capture. A pending count is the
number observed, which may be incomplete. It cannot establish the outcome
of an external operation.

**Ask Alan** previews the selected facts, any comparison and built-in source
for the current live Agent. Verify the recipient and choose **Attach to draft**.
Remove the chip to discard it. Only sending the draft shares it with the
Agent and its model. Changes after capture do not update the attachment.

**Try order** previews every row before filtering. **Unknown first** moves
Agents with an explicitly unknown tracked Tool effect ahead of the rest.
State and pending decisions remain visible. Any missing or stale evidence,
incomplete census, more than 128 rows or over 64 operations in one Machine
keeps the built-in order. Untracked external actions have no bearing here.

With two selected rows, **A first** or **B first** records your expectation
for that pair of unknown flags in built-in order. It replaces the example
with the same flags. **Forget last** removes the newest example. No row
names or operation IDs are saved. **Save revision** keeps the choice locally.
**Use here** changes this device’s Monitor after all examples pass.
**Undo order** restores the previous choice even after restart. If the
comparator changes, the old preferences stay on disk and Alan uses the
built-in order.

Use Quick Open to attach a Host by boot. External clients such as Codex
can submit work to Alan on your behalf. You can message Alan directly
while a client stays connected. Sending a message leaves its permissions
unchanged.

Open **Agents Monitor → External** and select an Agent to manage the
client's write access. **Allow writes** authorizes the waiting client.
**Revoke writes** blocks further client writes and pauses queued work
while the active turn can finish. Use **Stop** to interrupt it. **Allow
writes again** restores access only for the same live client. After the
turn ends, use **Resume queue** or **Discard all…** separately. Closing
a tile leaves the Host running. Verify the boot before reconnecting.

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

## Change a command on macOS

Find the command by name in Quick Open or choose **New command…**.
**Running filter**, **External filter** and **Activity label** are built in.
Run one, choose **Edit command…** and compare the result on current work.
Edit TypeScript or Rust directly. **Source & examples** shows the complete
document for changing its name, types, dependencies or tests. A proposal
from Alan opens with all definitions visible.
The label supplies the fallback when a real preview is missing. Disconnected
rows expose only state and source. Review, queue and permission indicators
stay under desktop control. Use **Restore default** to detach an override.
An import of a built-in by name copies the default if no local definition
exists. Importing a name cannot override a built-in.

**Try as TypeScript** converts a simple legacy expression for review. Alan
checks examples and replays affected uses on current work before accepting
a migration. Pinned expressions keep their original source. For other expressions
ask Alan to supply an equivalent function. Give changed behavior a new name.

**Ask Alan…** previews the exact copy before adding it to the selected chat.
Including values is optional. Only a matching final answer can offer **Review
command…**. Try the candidate on your work before applying. **Undo last
change** restores the previous bindings. **Remove Rust commands…** also
removes dependent copies and clears undo history.

For a local trial use `alan-gui --methods --json` with one request on stdin.
Start with `{"op":"discover"}`. The explicit `build` request compiles source
with rustup stable and the installed `wasm32-unknown-unknown` target.
Supply a direct example for each function. On macOS use
`{"typescript":"(xs: {pending:number}[]) => xs.filter(x => x.pending > 0)"}` as a definition body.
Use `{"typescript":"(xs, call) => call('keep', xs).length","imports":{"keep":"pending"}}`
to call the definition named `pending`. Offline functions run synchronously
in fresh native `nshs` interpreters in a confined child, with explicit
values, safe integers, no namespace or clock, and a shared time budget.
Code Mode accepts an async TypeScript body or a project `.ts` file
containing one synchronous function expression. The same file works in
`check_command`. Keep the source as a function expression without an
export or trailing semicolon. The upstream `nshs` checker supports a
subset of TypeScript. Types can be inferred. Declared kinds constrain
saved function boundaries. Add annotations for list elements, record
fields and local helpers. Dynamic values still need runtime checks.
The old expression grammar is frozen.

A `rust_fn` body contains Rust source such as
`fn apply(xs: Vec<i64>) -> i64 { xs.into_iter().sum() }`.
Use i64, bool, String, Vec or Value for nested records. Old `rust`
definitions keep their JSON ABI and revision.
Execution has no imports. Each call gets fresh memory, at most 4 MiB and
one million units of interpreter fuel. A single evaluation allows 64 calls.

### Upgrading saved commands

Close other Alan versions before upgrading. Alan checks all saved
scripts on first open, including independent copies, pinned programs
and undo history. It keeps the exact original bytes in
`monitor-order.pre-typescript.json` next to `monitor-order.json` before
publishing a verified replacement. It never rewrites your project files.

If verification fails, no command changes are published. Open the original
file with the previous Alan build. Fix incompatible commands or examples
there and retry. A conflicting backup blocks publication. Preserve both
files before resolving a conflict. For a deliberate rollback after a
successful upgrade, close Alan, preserve the current book separately and
restore a copy of the original under its original name for the old build.
Changes made since migration stay in the newer book.

To reuse a project script, save a separate `.ts` copy, check its
types and rerun its examples. New requests reject `.js` files and the old
`javascript` field.

### Let an Agent test its own changes

On macOS open the project you want Alan to work in and ask for a reusable
command. The built-in `check_command` tool validates explicit examples and
returns source for review. Use `write_file` and `edit_file` in the active
grant. Set a definition body to `{"file":"step.rs"}` or
`{"file":"main.ts","imports":{"f":"step"}}`. The program itself can also
be a project-relative JSON file. Every path resolves from the working
directory. No paths or build artifacts go into a portable proposal.

To import separate programs, pass `modules` on build. For example,
`{"left":"a.json","right":"b.json"}` exposes their entries as `left` and
`right`. Internal names are qualified, so either program can have its own
`step`. Existing references and examples move together. Conflicting aliases,
undeclared dependencies and out-of-scope reads fail before adoption.

### Compatibility with the earlier package

Earlier Hosts need the optional Quartermaster package for Rust trials.
This compatibility route predates offline script commands. The current built-in
does not use a workshop or require package installation.

Build the optional Quartermaster package from the repository root. Use an
unused output directory. Only the client enters the package. A separate
`personal-methods-workshop` directory holds the owner executable and the
native TypeScript interpreter. It uses the operator's Rust toolchain.
Install and select it only on the machine where it was built.

```sh
scripts/build-personal-methods.sh "$HOME/personal-methods"
alan q install "$HOME/personal-methods"
"$HOME/personal-methods-workshop/personal-method" --workshop "$HOME/method-trial"
```

The last command creates a new private directory. It listens for up to
ten minutes or 16 distinct requests that can evaluate code. Discovery runs
locally in the client. Keep it running while you use an Agent
with the `personal-methods` package and that directory as its writable
project. The Agent can discover, build and test through `personal_method`.
Grant only this disposable directory. It holds source, inputs and results.
Stop the command, retire the grant and discard the directory after review.
The command only processes bounded method documents. The tool's sandbox
remains active. Each compiler process has its own file and process policy.

The desktop rebuilds new code locally from the returned source. Workshop
results confer no installation rights. A saved binding retains its admitted
module across restarts. Compiling another revision does not alter a pin.
The package build itself does not activate a service on the user's Host.

## Finding work and inspecting access

- Start with Personal or choose a project in a draft. New chat inherits the
  focused work context on the selected machine. Chat without a project drops
  the project and keeps the machine. Unsupported remote starts explain why.
- Monitor shows live Agents, including decisions on hidden machines. Type in
  Quick Open to find other windows and saved work. Resume uses the current
  access checks. Open Tape to inspect a history or fork at a supported point.
- Files at `/` shows the connected client's tree. Agent files at `/agent/<pid>`
  exposes that Agent's interface. Open Context → View mounts or Monitor →
  Resources for `/proc/<pid>/namespace` and its raw text. Read and write
  describe mount modes. Service policy may still deny an operation.
- Attach accesses work on a peer. Mount imports a resource. Export grants a
  peer access to a specified resource. Owner Companion foreground access has
  its own activation and revocation controls.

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

### Save a command

Open **New command…** in Quick Open. Choose **Try command** for all
projects or the focused project. Inspect the projected rows, proposed
result and effects on shared definitions, then choose **Apply changes**.
This saves a command under the entry name on this device. It leaves the
Monitor and search bindings alone unless they follow a definition you
also changed. A list method receives the entire selection. A record
method returns one value per eligible row. Missing evidence prevents the
preview and the change.

Find that name in Quick Open. Opening Quick Open
alone never invokes a saved command. Each run shows a snapshot with scope
and values. Choose **Edit command…** to change it, ask Alan, try a different
scope, remove the command or undo the last change. A project command
stays with the saved project key when focus moves. Scope filters existing
visible observations. It gives no additional access to work.
