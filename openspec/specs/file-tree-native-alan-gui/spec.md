# file-tree-native-alan-gui Specification

## Purpose

Define how the native desktop attaches to Alan through aP, preserves the
identity of a target across asynchronous operations and manages the
lifetime of the Hosts it owns.

## Requirements

### Requirement: Alan GUI projects exclusively over aP without private runtime state
`Alan.app` SHALL operate purely as a native `aP` client under `AgentActorView::Client`—including `Quartermaster` (`/mnt/package`) and `Memory` (`/mnt/mem`)—leaving `/proc/<pid>`, AgentFS, rollouts/checkpoints, and `EmbeddedAlan` as sole runtime authorities, with no private business DB, embedded PTY, ambient daemon, direct System Store access, or `cli_bridge.rs` package subprocesses; secret input SHALL stay on the Host credential stdin adapter.

#### Scenario: Closing window vs quitting host-managed App
- **WHEN** a user closes the `Alan.app` window (`⌘W` or close button) vs explicitly quitting `Alan.app` (`⌘Q`)
- **THEN** closing the window keeps `Alan.app` and its app-hosted `alan host serve` projects running (`keep_alive_on_close`)
- **AND** quitting prompts if any managed project is actively running, then closes managed `host serve` stdin pipes for graceful checkpoint/shutdown while only detaching externally owned terminal instances without claiming persistence if shutdown fails

#### Scenario: Terminal attach targets active Focus via host runtime directory
- **WHEN** the user invokes terminal handoff for the active Focus (`/agent/root` or `/agent/<pid>`)
- **THEN** the GUI prepares `alan attach --runtime-dir <dir> --agent <path>` from validated Host metadata rather than interpolating projected text into a shell or relying on an unsupported socket flag

#### Scenario: Quartermaster tile operates over /mnt/package without CLI subprocesses
- **WHEN** the user opens `Quartermaster`, toggles a package binding, or reads a package manual
- **THEN** `Alan.app` performs all reads, event streaming, and commit-on-clunk control mutations over the attached `/mnt/package` `aP` tree
- **AND** no `alan q` subprocess is spawned to list, enable, disable, uninstall, or install packages

### Requirement: Desktop discloses client scope and attention
The desktop SHALL automatically host or attach to the user's canonical `alan9`
instance on launch, while exposing explicit selection for any `--isolated` or
other live instances, pending decisions, and source-backed evidence without
requiring a permanent inspector. Quick Open SHALL preserve all approval gates.

#### Scenario: Live companion lists instances but attaches only on explicit selection
- **WHEN** `Alan.app` scans for running instances beyond the user's canonical `alan9` instance
- **THEN** it automatically attaches to the canonical instance when live and ready, while listing `--isolated` or other runtime directories whose `host.json` is owned by the user, private (`0600`), `ready`, protocol ≥ 4, and backed by a live pid without attaching to them until the user selects one (or passes `--attach <runtime-dir>`)
- **AND** an attached view keeps `alan9` X-Ray collapsed by default, cites namespace source paths (never host backing paths), and treats `alan attach…` as a copyable command without spawning a host or terminal

#### Scenario: Needs You separates human decisions from Inbox and keeps unavailable panels distinct
- **WHEN** `Alan.app` renders pending `requests/*`, `inbox/*` digests, and disconnected or unbacked projections
- **THEN** human approval requests stay separated from passive `Inbox` digests, disconnected projects or missing owner contracts render explicit unavailable/read-only state rather than synthetic zeroes or fake write actions, and credential secrets are never displayed or logged

### Requirement: Alan.app hosts or attaches to the canonical single instance and surfaces external work live
`Alan.app` SHALL host the canonical `alan9` instance when none is running, or
attach to the live canonical instance as a non-owning client when already
running, instead of spawning a separate `alan host serve` child per project.
All Workstreams created inside the canonical instance—including those delegated
by external `alan mcp-serve` or `alan rpc` clients—SHALL appear live in
`Alan.app` with their origin, human-only Yield prompts and separate external
client access management under ADR-0071.

#### Scenario: Opening multiple projects reuses the single canonical host
- **WHEN** a user opens two different projects in `Alan.app`
- **THEN** `Alan.app` creates or resumes two isolated Workstreams inside the single canonical `alan9` instance
- **AND** no second `alan host serve` process is spawned

#### Scenario: Externally delegated Workstream is immediately supervisable in Alan.app
- **WHEN** an external agent starts a task via `alan mcp-serve` against the canonical instance
- **THEN** the Workstream appears live in `Alan.app` with its external delegation badge and real-time activity
- **AND** the user can guide the Agent or answer a human-only Yield without changing the external client’s authorization

### Requirement: Standalone desktop package builds offline outside CLI workspace
The `apps/alan-gui/` Rust package SHALL build and verify offline against the package’s pinned `nsh` macOS crates without adding GUI dependencies to Alan's root `Cargo.toml`, `Cargo.lock`, or `crates/`.

#### Scenario: Offline checks pass cleanly on macOS without root workspace changes
- **WHEN** a developer runs `cargo check --offline --locked`, `cargo test --offline --locked`, and `CARGO_NET_OFFLINE=true nsh check` inside `apps/alan-gui/`
- **THEN** with dependencies provisioned, all checks pass offline and the GUI stays outside the CLI workspace. The repository size gate also checks the standalone GUI

### Requirement: Lifecycle covers all managed work

The desktop SHALL use one activity projection per boot across the system bar, Quit and Stop Host. It SHALL distinguish managed work from independently owned clients.

#### Scenario: Exit while a child works and the main window is hidden
- **WHEN** a managed Root is idle and a child is running, queued, waiting on a decision or waiting for an event
- **THEN** Quit or stopping that Host surfaces the affected work even with no visible window
- **AND** stale or partial peer coverage cannot establish idle, and cancellation leaves the hosts running

#### Scenario: Shutdown cannot prove persistence
- **WHEN** the user confirms Quit and a managed Host times out, exits unsuccessfully or cannot flush a checkpoint or delivery
- **THEN** stop admission, request graceful shutdown, retain failure information and report unconfirmed outcomes before exit
- **AND** neither pending approvals nor queued inputs are promised durable or silently resubmitted
- **AND** no detached worker remains and external terminal Hosts are only detached

### Requirement: Target identity survives asynchronous operations

The client SHALL pin each submission, response, stop, continue and rollback to its intended boot and concrete Process, preserving request, submission and checkpoint identities where applicable.

#### Scenario: Same directory and PID, different boots
- **WHEN** another boot becomes live first, the Root changes or the user switches focus before dispatch
- **THEN** only the original launch operation can claim its pending input and mounts
- **AND** stale targets fail visibly without retargeting, and rejected input returns to its own draft

#### Scenario: One child exits or observation fails
- **WHEN** the selected child's tape disappears or peer enumeration is incomplete
- **THEN** reconcile against Process lifecycle, preserve live siblings and distinguish partial coverage from an empty list
- **AND** expose pending, active, paused and uncertain submissions by ID without replaying uncertain writes

### Requirement: Alan GUI configures custom endpoints over CLI stdin without exposing secrets
`Alan.app` SHALL provide a `+ Custom Endpoint` form in `Settings -> Connections
& Routing` for all four built-in generation protocols, local no-auth, and
non-secret custom headers. `Alan.app` SHALL pipe API keys solely via child
process stdin (`--api-key-stdin`), MUST NEVER pass secrets in CLI argv or
persist them in GUI files, SHALL reject forbidden auth headers client-side,
SHALL clear secret buffers on save or close, and SHALL display `driver=` /
`endpoint=` metadata.

#### Scenario: User saves an authenticated custom endpoint via stdin pipe
- **WHEN** a user fills out the `+ Custom Endpoint` form with a protocol, base
  URL, model ID, non-secret custom headers, and an API key, then clicks `Save &
  Test`
- **THEN** `Alan.app` executes `alan account add custom ... --api-key-stdin`
  delivering the API key solely through child process stdin (never in argv),
  runs `alan connection test` for the created profile, refreshes routing state,
  and immediately clears the in-memory API key field

#### Scenario: User saves a local no-auth custom endpoint without secrets
- **WHEN** a user configures a local endpoint (such as `http://localhost:11434/v1`)
  and enables `No API key (local / Ollama)`
- **THEN** `Alan.app` invokes `alan account add custom ... --no-auth` without
  prompting for or piping a secret
- **AND** the saved profile row displays its reported `driver=` and `endpoint=`
  metadata cleanly

#### Scenario: GUI rejects forbidden auth headers before invoking CLI
- **WHEN** a user enters `Authorization`, `Proxy-Authorization`, `x-api-key`,
  `x-goog-api-key`, or `Cookie` in the custom HTTP headers editor
- **THEN** `Alan.app` displays a client-side validation error directing the user
  to the masked API key field and does not invoke `alan account add custom`

### Requirement: Desktop commands follow the scope of the selection
The desktop SHALL keep new chat in the Alan menu and on the keyboard. It SHALL leave Chat and Tape with the Agent window and avoid permanent Agent, New chat, Diff, or `Ask Alan` buttons on the system bar. Line selections inside a `Files` preview SHALL expose contextual `Ask Alan` directly beside the selected lines with an anchored destination chooser and a preview footer fallback.

#### Scenario: A user starts a conversation from a project
- **WHEN** a project is active and the user opens the Alan menu
- **THEN** the new chat command identifies the inherited project and its shortcut
- **AND** Command-N starts a separate draft in that project and Shift-Command-N starts an unbound draft

#### Scenario: A user references selected lines
- **WHEN** a `Files` tile opened from a live conversation has selected lines in preview
- **THEN** a floating contextual `Ask Alan` pill with the selected line range appears beside the selected line or cursor inside the preview (clamped within the viewport), with a footer fallback in the preview status bar when scrolled out of view, and no `Ask Alan` button appears in the global system bar
- **AND** when the originating Agent still has a matching mount, activating it or pressing Command-Return adds the path and line range to the original conversation's editable text draft without submitting it or modifying another conversation
- **AND** clearing the selection dismisses the floating pill

#### Scenario: Choose a draft for a selection
- **WHEN** the user opens the `Ask Alan` destination menu from the floating pill chevron
- **THEN** the menu anchors beside the floating pill, offers a new conversation, and shows the status of live Agents in that boot with a matching readable mount for the file
- **AND** selecting a recipient adds only the path and line range to its editable draft without granting access, sending input or changing control
- **AND** the default action uses a new draft if the originating conversation is gone
- **AND** an unavailable explicit recipient or a command draft must not redirect the reference to another Agent

#### Scenario: A user reviews project changes
- **WHEN** a turn has a completion receipt and the Host reports a project diff
- **THEN** the receipt offers to open the Host's current project changes in a separate Diff window
- **AND** without reported changes the receipt omits this action
- **AND** Command-D, /diff and Quick Open remain available for explicit inspection

### Requirement: Work with an externally operated Process
Alan Dev SHALL discover live Hosts without reading private task data before
attachment and show children of an attached Host. The user SHALL be able to
guide the same Agent without changing the authorized client’s access.
Chat and Quick Open SHALL omit control transfers.

#### Scenario: Manage external client access in Agents Monitor
- **WHEN** the user explicitly allows or revokes writes under External client access
- **THEN** target the displayed boot, Process and delegation revision under the owner’s authority
- **AND** a stale selection cannot change authorization for another Agent and restoring access never resumes queued input

#### Scenario: Review another window
- **WHEN** a request from A needs a decision while the user drafts in B
- **THEN** the user can return to A without losing the draft, decide only that request and reject stale decisions

#### Scenario: Close the view
- **WHEN** a user closes a view of a delegated Agent
- **THEN** control and Host ownership remain unchanged
- **AND** after owner exit the GUI cannot silently redirect an old command to another boot

### Requirement: Attribute each message independently of current control
Chat SHALL show the origin of each versioned desktop or delegated input from
the committed message. The Host SHALL override any origin claimed by a delegated
writer. Display provenance MUST NOT grant authority or change the model role.
Alan replies and ordinary prompts SHALL use regular body typography, including
during streaming. Shell commands SHALL retain monospace styling.

#### Scenario: Guidance between two external submissions
- **WHEN** an external agent submits work, the desktop user adds guidance and a queued external input runs after the turn
- **THEN** both external prompts carry a visible External agent label, the user's guidance is right-aligned and Alan replies flow as left-aligned Markdown without a repeated byline
- **AND** this distinction survives reattachment and restoration without inferring authorship from text or current control

#### Scenario: Earlier records lack origin
- **WHEN** a user-role message lacks a recognized origin
- **THEN** Chat uses a neutral Input label without attributing it to the user or naming an external client

#### Scenario: Read a short reply in a narrow tile
- **WHEN** a turn has no selected delivery or observed check
- **THEN** the reply appears once and Turn details reveals execution data on demand
- **AND** when the Host reports project changes the receipt offers View project changes without opening details
- **AND** the control owner, handoff action and queue disclosure share a row when they fit

#### Scenario: Review a confirmation in a narrow tile
- **WHEN** the owner reviews a confirmation in Chat or the cross-project inspector
- **THEN** the decision buttons wrap within the available width so that the rejection action remains visible and reachable

### Requirement: Desktop separates focus, continuation and explicit fresh start

Desktop SHALL confirm independent continuation only against matching Process
evidence. Opening a history preview or restoring a local layout SHALL NOT
submit work, start a replacement Host or silently create a fresh conversation.

#### Scenario: A mixed-version Host cannot confirm the selected recording

- **WHEN** a history selection or saved slot cannot be resumed or verified
- **THEN** the client preserves the draft, shows unavailable or unconfirmed status and offers a separate fresh start only on explicit selection

#### Scenario: The original Process is still live

- **WHEN** the selected owner is verified live and accessible
- **THEN** the client offers focus or attachment without replay or duplication

### Requirement: Monitor explains attention for the selected project
The desktop Monitor SHALL separate pending request count, Agents with unconfirmed outcomes, running Agents and unread workflow digests for the selected bound local project. Partial or stale evidence SHALL NOT appear as a confirmed zero. Expanding the summary SHALL preserve the destination, draft, ordering, request state and Inbox read markers. It SHALL use existing observations without a new background poll or model request.

#### Scenario: Two projects share a Host
- **WHEN** multiple Agents have similarly titled requests and only some belong to the selected project
- **THEN** the summary counts each distinct visible request by boot, process and request identity for that project and retains its review target

#### Scenario: Project directory is unbound and bound again
- **WHEN** the new binding occupies the same directory as an existing independent Agent
- **THEN** only a session whose Host-reported launch key and directory match the current project contributes to its summary or is selected as its live Workstream
- **AND** an Agent without a launch key remains accessible in the global Monitor without attributing its requests to the project

#### Scenario: Inspection with missing evidence
- **WHEN** an Agent has no current observation or its request coverage is incomplete
- **THEN** the summary identifies the gap and keeps independently verified sources available

#### Scenario: Passive reports
- **WHEN** the user expands a project and subsequently selects another project
- **THEN** unread digest details remain unacknowledged and the previous project's sources are hidden

### Requirement: Monitor actions stay bound to their evidence
The desktop SHALL revalidate the selected local project and the displayed item before an explicit action. The existing request review, AgentFS and project Inbox SHALL remain authoritative. Reading a source SHALL NOT answer a request, acknowledge a report, retry an operation or clear uncertainty.

#### Scenario: Two similar requests
- **WHEN** the user reviews one request from the expanded project summary
- **THEN** the existing decision UI targets only that boot, Agent and reviewed request
- **AND** switching projects or replacing the request before the click cannot retarget it

#### Scenario: Earlier work remains uncertain
- **WHEN** the latest action does not account for an unresolved action, uncertain submission or unknown tool effect
- **THEN** the user can inspect the affected Agent's actions, queue or continuity evidence respectively and return to the original draft
- **AND** fresh complete evidence of settlement removes the corresponding warning while missing coverage cannot establish zero

#### Scenario: One report handled
- **GIVEN** two one-shot workflows have produced reports while the desktop's canonical Host remains live
- **WHEN** the user explicitly marks one displayed run read
- **THEN** only that bound project's selected run is acknowledged and the desktop reloads authoritative unread state
- **AND** an unavailable or mismatched receipt cannot produce a success confirmation

### Requirement: Alan GUI coordinates SWR refresh and real upstream quota probes
Opening `Settings -> Accounts` or `Inspector -> Usage` in `Alan.app` SHALL
render cached routing state immediately and trigger a non-blocking SWR refresh
(120-second TTL) for missing or stale accounts. Clicking `Refresh` in Accounts
or `Refresh quota` in Account Detail SHALL execute a real upstream quota probe
before reloading `RoutingOverview`.

#### Scenario: Opening Accounts or Inspector Usage triggers non-blocking SWR refresh
- **WHEN** the user opens `Settings -> Accounts` or `Inspector -> Usage` while
  cached snapshots are older than 120 seconds or missing
- **THEN** `Alan.app` renders cached state immediately without a blocking wall
  and dispatches a background stale-aware refresh (`--stale-secs 120`)

#### Scenario: Clicking Refresh or Refresh quota probes upstream before reloading state
- **WHEN** the user clicks `Refresh` in `Settings -> Accounts` or `Refresh
  quota` in Account Detail
- **THEN** `Alan.app` runs a real upstream quota refresh (`alan account quota
  --refresh` or live `aP` `ctl`) before reloading `RoutingOverview`
- **AND** updated balances, windows, and freshness timestamps appear cleanly

### Requirement: Alan GUI Accounts list and detail render multi-metric Quota and Usage cards
`Settings -> Accounts` SHALL render multi-metric account summaries (plan,
balance and/or tightest window with relative reset, reported spend or local
usage, cooldown, freshness), and Account Detail SHALL include a Quota & Usage
card with window bars, pace, balance breakdowns, separate Alan local usage,
console link, and stdin-only optional billing admin key entry.

#### Scenario: Accounts list displays multi-metric quota, plan, cooldown, and freshness
- **WHEN** `Settings -> Accounts` renders configured accounts
- **THEN** each account row shows non-secret plan metadata when known, primary
  balance and/or tightest window with relative reset countdown, reported spend
  or Alan local usage fallback when balance is unavailable, cooldown pill, and
  freshness

#### Scenario: Account Detail displays Quota and Usage card with bars, pace, and console link
- **WHEN** the user opens an account in `Settings -> Accounts`
- **THEN** Account Detail renders a Quota & Usage card containing source and
  freshness badges, `Refresh quota`, multi-currency/scope/`granted`+`topped_up`
  balance rows, window meter bars with relative reset countdowns and pace
  indicators, `Reported spend`, a separate `Alan local usage` section (`Today`/
  `7d`/`30d`), and the official billing console URL

#### Scenario: Billing admin key entry uses stdin pipe and clears secret memory immediately
- **WHEN** the user configures an optional read-only OpenAI or Anthropic Admin
  billing key from Account Detail
- **THEN** `Alan.app` pipes the key exclusively over child process stdin
  (`alan account set-billing-key <id> --api-key-stdin`), never passes it in
  argv or persists it in GUI files, and clears the in-memory secret buffer
  immediately on save or close

### Requirement: Inspector Usage surfaces active account or pool candidate quota
`Inspector -> Usage` SHALL display the active account's (or active pool
candidate's) live quota summary, tightest window bar with relative reset
countdown, freshness/source, and Refresh trigger alongside session `Tokens`,
`Limits`, and `Model & routing` without fabricating zeros or conflating session
usage with upstream balance.

#### Scenario: Inspector Usage renders active quota distinctly from session consumption
- **WHEN** the user opens `Inspector -> Usage` for a focused session bound to
  an account or routing pool
- **THEN** `Alan.app` displays the active account (or active pool candidate)
  quota card separately from session `Tokens` and `Limits`
- **AND** unavailable upstream balances remain explicitly unavailable/unknown
  rather than synthetic zeros
