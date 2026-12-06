# Alan.app — Alan9 Workbench (nsh 0.8.0)

A pure-Rust NSH 0.8.0 macOS workbench (`Alan`) for multi-project Alan9 orchestration and live aP/HITE attachment. It pairs a micro-skeuomorphic **Project Rack** (`Top | Side`) and iOS 6-inspired split-drawer recessed bay with Root-First lazy boot, cross-project `Needs You` Yield triage, mechanism-first `Isolated (CoW)` workstreams, and isomorphic **Field** (`Silver` / `Black`) and **Swiss** (`Light` / `Dark`) editions.

## Architecture & UX

- **Root-First & zero-`sleeping` lifecycle.** Projects start `idle` with zero `sleeping`/`Wake` states or prompts. Selecting a project lands directly on its `Root` narrative, Cron Inbox summary, and live Composer; submitting a prompt transparently lazy-boots (`idle → starting... → running`). Externally launched terminal hosts appear with a discreet `tty` badge. A trailing `Scratchpad (--ephemeral)` slot starts isolated ad-hoc runs without mutating persistent project Ledgers.
- **aP-only client boundary.** Each live attachment connects over `namespace.ap.sock` (`{"op":"attach_client"}`, boot-id verified) and interacts strictly through Client-view surfaces (`io/input`, `machine/ctl`, `requests/<id>/response`, `machine/tape`, `machine/ui/*`, `actions/*`) plus Host grant commands (`alan host grant`) and host CLI discovery. Closing or detaching leaves external terminal hosts running.

| Zone | Source & Behavior |
| --- | --- |
| **Project Rack & Split Bay** (`Top \| Side`, `⌘E`) | Micro-skeuomorphic `Top` (horizontal 1U Eurorack + downward split bay) or `Side` (vertical 1U rack + rightward pull-out bay) with `Pin`, inline `+ New Workstream`, `Scratchpad (--ephemeral)`, and `+` project binding. |
| **Needs You Yield Bar** (`36px`, `⌘J`) | Global blocking alert bar directly below the topbar (`[1/N]` cycling, inline `Approve`/`Deny`, expandable `Inspect`, and `Jump ↗`). Passive Cron Inbox digests remain non-blocking. |
| **Center Stage** (`Chat \| Tape \| Changes`) | Clickable Focus Breadcrumb (`project / Root ▸ ...`), live Markdown + collapsed `Action Summary` disclosures, Inline Live Process Cards, Handoff Receipt Cards (verdict, Proof Chips, Delivery Anchor, Machine Telemetry strip), per-Checkpoint click-to-rollback in `Tape` (`⌘T`), full-width `Changes` diff view (`⌘D`), and discreet `Terminal ↗` / `Editor / Finder ↗` handoff. |
| **Mechanism-First Isolation** | `Read-Only`, `Shared`, and `Isolated (CoW)` (native APFS `clonefile(2)` / Linux `FICLONE` with deterministic `git worktree` fallback) paired with autonomous sync, recovery, and topology-adaptive delivery. |
| **Right Inspector** (`⌘\` / `⌘I`) | Collapsed by default; 2-tab OS X-Ray (`Mounts & Inbox` \| `Files` with `Mount in Finder` via `alan ns reify`). |
| **Composer & Host Mount Chips** (`⌘⇧M`) | Idle (`Enter` send, `!` CMD mode, `@` files, `/` slash) and Running (`Enter` queue, `⌘Enter` steer, `Esc` interrupt). `⌘⇧M`, `/mount`, or folder drag-and-drop attaches `RO`-default Mount Chips (`click`/`Tab` toggles `RO` ↔ `RW`) resolved via `alan host grant` without exposing raw Host paths in `io/input`. |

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
- `--stage <conversation|tape|changes>` — initial Center Stage tab
- `--drawer <mnt|fs|closed>` — initial Right Inspector state (`Mounts & Inbox`, `Files`, or `closed`)
- `--rack <top|side>` — Project Rack orientation (`top` default or `side`)
- `--rack-bay <open|closed>` — initial Project Bay drawer state
- `--settings <tab>` — open Settings modal on launch
- `--theme <light|dark>` — initial palette theme (`light` or `dark`)
- `--style <field|swiss>` — initial hardware/typographic edition (`field` or `swiss`)
- `--probe [runtime-dir]` — print headless aP projection without opening a window

## Keyboard Shortcuts

- `⌘K` — open/close Command Palette (`Esc` closes)
- `⌘E` — toggle Project Bay split drawer
- `⌘⇧M` — open Host Mount picker (`RO` / `RW` chips)
- `⌘O` — open/bind a project folder
- `⌘,` — toggle Settings
- `⌘\` or `⌘I` — toggle Right X-Ray Inspector
- `⌘T` — toggle `Tape` view (`Chat` ↔ `Tape`)
- `⌘D` — toggle `Changes` diff view (`Chat` ↔ `Changes`)
- `⌘.` — stop/interrupt focused run
- `⌘J` — cycle and jump to next blocking `Needs You` Yield
- `⌘⇧C` — copy `alan attach --runtime-dir <dir> --agent <path>` command
- `⌘⇧L` — toggle `Light` / `Dark` theme
- `⌘R` — rescan runtime instances and refresh projects
- `⌘1–9` — switch project (or running terminal instance)
- `Esc` — dismiss overlays, unpinned Project Bay, or return to `Chat`

See the [Alan9 Workbench UX Design](../../openspec/changes/refine-alan-gui-workbench-ux/design.md) for the full specification and interactive hardware architecture.
