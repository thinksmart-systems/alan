# alan-interaction-model Specification

## Purpose
Define Alan's interactive terminal contract for an inline Agent REPL, including
transcript order, temporary completion UI, actionable errors, and safe detach.

## Requirements

### Requirement: Interactive Alan uses a shell-like inline transcript
When `alan` runs in an interactive terminal, the renderer SHALL present one
continuous terminal transcript: accepted user input SHALL appear as a `: ` (Agent) or `! ` (command)
line, Agent output SHALL follow it in terminal order, and the next contextual two-line
prompt SHALL appear immediately after the output. The prompt SHALL NOT be pinned
to a full-height bottom composer. Committed transcript SHALL remain available
in the host terminal's scrollback.

#### Scenario: A task completes in the inline REPL
- **WHEN** a user submits a task to the attached Root Agent Process
- **THEN** the submitted line is shown with its `: ` or `! ` route marker
- **AND** Agent output follows in the same terminal flow
- **AND** the next editable `: ` prompt follows the output

#### Scenario: Completion candidates are opened
- **WHEN** a user enters a slash command or a `$` skill or `@` file reference
- **THEN** matching candidates appear in a temporary inline list adjacent to
  the current prompt
- **AND** arrow keys, Tab, Enter, and Escape retain their documented selection
  and dismissal behavior
- **AND** closing the list returns to the compact transcript-and-prompt layout

### Requirement: Interactive errors are visible in terminal output
The interactive renderer SHALL show an actionable terminal summary whenever a
task, attachment, or input error prevents or ends an interactive operation.
Diagnostic details MAY remain in logs. For one-shot execution, results SHALL be
written only to stdout, diagnostics SHALL be written to stderr, and failure
SHALL return a nonzero exit code.

#### Scenario: An interactive task fails
- **WHEN** the Agent task or its Connection fails
- **THEN** the user sees the failure in terminal output without consulting logs
- **AND** the error does not claim the task succeeded

#### Scenario: Ctrl-D exits at an empty prompt
- **WHEN** the user presses Ctrl-D with an empty composer and no pending Agent
  input
- **THEN** the renderer restores terminal modes and the application shuts down its owned instance
- **AND** pending work is not left executing in a detached Host or replayed automatically
- **AND** completed effects remain completed and uncertain outcomes are reported truthfully

#### Scenario: Ctrl-D preserves pending Agent input
- **WHEN** the user presses Ctrl-D while a confirmation or structured-input
  request is pending
- **THEN** the renderer remains attached
- **AND** the request remains available for a response

### Requirement: Foreground project authorization is discoverable
Interactive Alan SHALL offer a host-local project selection and authorization
flow through the existing Host Mount authority. Host cwd SHALL be only a
candidate until explicitly approved. The user SHALL see the requested access,
approve/change/cancel choices, and the resulting project-relative cwd. Raw Host
paths SHALL remain outside Agent-visible files.

#### Scenario: Fresh invocation has no project grant
- **WHEN** Alan starts inside a Host project without an active grant
- **THEN** it explains that project access is not authorized and offers `/project`
- **AND** neither rendering the suggestion nor pressing a default Enter grants access

#### Scenario: Agent requests a directory
- **WHEN** an Agent Process requests a Host Mount
- **THEN** the foreground CLI presents the label, reason and access scope with a native approval flow
- **AND** the user can complete or cancel it without discovering instance sockets or PIDs
- **AND** approval is recorded only by the existing Host Mount authority

#### Scenario: Project authority is revoked
- **WHEN** a selected grant is revoked or unavailable
- **THEN** Alan shows that the project is unavailable and offers a new explicit selection
- **AND** stale completion entries and execution do not retain that authority

#### Scenario: Project authorization reply is lost
- **WHEN** the Host approves a selected project but the client loses the reply
- **THEN** the client retains the operation identity allocated before submission and reports the outcome as unconfirmed
- **AND** explicit reconciliation against the same Host invocation returns the original grant outcome without granting again
- **AND** a different directory or access mode cannot reuse that operation identity
- **AND** another project selection remains unavailable until the outcome is resolved, while help and quit remain available
- **AND** an already-revoked grant is never recreated by retrying its original operation

#### Scenario: Completed directory selection is delivered again
- **WHEN** a completed project directory control is delivered again after later navigation
- **THEN** the existing completed Action identity prevents another cwd effect or duplicate Action
- **AND** restoring that Action evidence does not replay the original directory change

### Requirement: Accepted inputs have visible disposition
Alan SHALL acknowledge authoritative admission with a visible submitted input
and its running, queued or paused disposition, correlated with the existing
submission identity. It SHALL distinguish admission from completion and SHALL
NOT replay an input to repair missing display state.

Successful delivery to `io/input` alone SHALL NOT be treated as admission.

#### Scenario: The Agent Machine publishes a receipt
- **WHEN** input arrives through `io/input`
- **THEN** the Agent Machine SHALL publish the existing submission identity and its current admitted disposition through AgentFS-owned renderer files only after the durable admission boundary succeeds

#### Scenario: A renderer reconnects
- **WHEN** a renderer reattaches to the Agent Process
- **THEN** it SHALL read an authoritative snapshot to distinguish accepted paused work from unacknowledged delivery
- **AND** renderer timers, pending local entries and optimistic writes SHALL NOT supply that authority

#### Scenario: Observation fails
- **WHEN** the renderer cannot observe admission
- **THEN** the failure SHALL remain explicit and SHALL NOT implicitly continue, discard or resubmit work

#### Scenario: Input is admitted behind paused work
- **WHEN** the user submits a follow-up to a paused queue and admission succeeds
- **THEN** its text appears once with a queued disposition and visible pending count
- **AND** the UI explains the existing continue/discard actions

#### Scenario: Delivery awaits authoritative admission
- **WHEN** the input stream accepts bytes but no matching Machine admission receipt has been observed
- **THEN** the UI shows an unconfirmed submission and preserves its exact identity
- **AND** it does not claim an accepted queue entry, settled cancellation or safe project-control boundary from that delivery alone

#### Scenario: A client reattaches to accepted paused work
- **WHEN** the same Agent Process publishes a reliable paused queue snapshot containing previously admitted input identities
- **THEN** the UI distinguishes those accepted pending entries from locally delivered but unconfirmed entries
- **AND** accepted paused work does not alone block explicit project reauthorization at the existing safe Machine boundary
- **AND** the control operation neither consumes the queue nor grants access without explicit Host Mount approval

#### Scenario: Admission fails
- **WHEN** the authoritative input write is rejected
- **THEN** the draft remains editable and the rejection is visible
- **AND** it is not displayed as accepted or completed

#### Scenario: Cancellation has not settled
- **WHEN** a cancellation request is sent but its result is not confirmed
- **THEN** the UI distinguishes the pending request from a confirmed cancellation
- **AND** local editing and help remain usable while the control operation waits
- **AND** unknown effects are never described as rolled back

### Requirement: Effective model selection is truthful
Alan SHALL expose the effective Connection profile and model, or explicitly
state that a value is unknown. Model selection SHALL use the active Connection's
catalog and authoritative binding; renderer-only labels SHALL NOT claim success.

#### Scenario: Model selection succeeds at an input boundary
- **WHEN** the user selects an available model and the owning Connection confirms the change
- **THEN** subsequently admitted inputs use that model
- **AND** already-admitted work retains its previous binding
- **AND** the displayed effective model reflects the confirmed selection

#### Scenario: Catalog or selection is unavailable
- **WHEN** the catalog cannot be read or the selection cannot be applied
- **THEN** Alan explains the failure without inventing model entries
- **AND** the last confirmed binding remains effective

### Requirement: Self-development readiness is demonstrated by execution
A claim that Alan supports supervised self-development SHALL be backed by a
real foreground CLI run in which Alan inspects its own instructions and source,
edits a bounded change in an explicitly authorized isolated checkout, runs
relevant checks and reports the actual diff. Independent review and a fresh
candidate launch SHALL verify the result. Approval and review do not substitute
for Alan performing the development work.

#### Scenario: A candidate completes a self-development task
- **WHEN** Alan produces a scoped source change and its focused check through governed Tools
- **THEN** acceptance records the source revision, diff, commands, exit statuses and candidate build identity
- **AND** an independent reviewer verifies the patch and the freshly launched behavior
- **AND** a fixture-only or operator-authored result is not counted as self-development

#### Scenario: A required operation is unavailable
- **WHEN** authorization, editing, build/test execution or recovery cannot be completed through the product flow
- **THEN** readiness remains unqualified and the specific failed gate is recorded
- **AND** hidden operator wiring or disabled sandbox protection does not count as passing

### Requirement: Interactive Send follows the addressed turn
Interactive clients SHALL guide the selected running Alan turn on ordinary
Send and use follow-up scheduling when idle or paused. Clients SHALL keep
queue selection, explicit commands, request answers, and Stop distinct.
Guidance SHALL leave the external client's authorization unchanged.

#### Scenario: Change course on work started by an external client
- **WHEN** a user sends a message to a running Alan Agent started through an authorized external client
- **THEN** the message addresses that Agent as steering input without pausing its queue or changing client access
- **AND** a client progress report alone cannot establish that an Alan turn is running or that the external client received a command

#### Scenario: Request later work in the terminal
- **WHEN** a terminal user presses Enter with a regular message during a running turn
- **THEN** the message guides that turn and Tab explicitly queues a follow-up instead when no completion or pending request consumes the key
- **AND** idle Enter starts work, explicit commands keep ordered execution, and pending decisions remain scoped to their request

#### Scenario: The target turn ends before accepting guidance
- **WHEN** the Host reports the guidance was too late
- **THEN** the client reports non-delivery and does not silently resubmit it as new work
- **AND** loss of an acknowledgement alone never proves non-delivery or triggers replay

### Requirement: Self-hosting is demonstrated across successive running builds

A self-hosting claim SHALL identify its tested scope and demonstrate two
successive supervised self-development transitions from A to B and from the
running B to C. Each SHALL meet the existing foreground self-development
requirement. Alan SHALL perform implementation, testing, correction and
candidate launch without external coding-agent or operator implementation
or rescue. Independent verification SHALL cover both freshly launched builds.

#### Scenario: The successor develops the next version

- **WHEN** B begins a distinct development task after A produces B
- **THEN** the recorded executing artifact matches the accepted B and each transition links its source, diff, checks, build identity, launch and review
- **AND** a fresh C demonstrates both improvements with the user's earlier work preserved
- **AND** a claim of improving development itself additionally demonstrates use of the changed development tool on a fresh case

#### Scenario: The operator supplies a missing step

- **WHEN** an operator patches the candidate, another coding agent repairs it or A completes B's failed task
- **THEN** the attempt remains recorded and cannot qualify the chain
- **AND** human decisions, independent review, toolchains, CI and model inference are recorded separately from implementation assistance

### Requirement: Self-hosting preserves independent control and recovery

Qualification SHALL demonstrate that the candidate cannot expand its grants,
weaken its own acceptance checks, authorize its own promotion or disable the
only working recovery path. The user SHALL retain control of activation.

#### Scenario: Candidate fails at handover

- **WHEN** a candidate fails before or after switching and inference is unavailable
- **THEN** an independent path restores a working predecessor with one writer and preserves newer data, incompatible definitions and failure evidence for reconciliation
- **AND** completed effects are not replayed and actions dependent on unknown outcomes remain blocked

#### Scenario: The conditions of acceptance change

- **WHEN** the tested artifact changes, a required grant is revoked or a candidate attempts to change the independent criteria
- **THEN** promotion stops and the previous acceptance evidence cannot authorize the changed operation

### Requirement: Evidence for improvements to Alan's own development

Alan SHALL demonstrate a development improvement through the existing
two-transition self-hosting procedure, followed by a fresh task using
the resulting tool. The comparison SHALL keep the original failures,
unplanned help and independent criteria visible.

#### Scenario: A faster search reaches the same result

- **WHEN** a successor uses bounded directory search to locate unfamiliar code
- **THEN** the selected results and truncation respect the existing ordering, ignore rules, read limits, cancellation and grant boundaries
- **AND** the comparison distinguishes work avoided from wall time and model calls

#### Scenario: A trial request no longer matches the evidence

- **WHEN** the author or candidate executable, approval, check results or required authority no longer match the independent trial decision
- **THEN** the controller refuses the trial and retains the previous usable build
- **AND** a trial cannot approve installation or count as a formal daily-use observation

### Requirement: Change an evaluated program without leaving the work

Alan SHALL let a person review a supported checked calculation from its
originating Action, try changes on the same input and decide whether to
retain them. The original work SHALL remain usable if a candidate fails.

#### Scenario: Agent summarizes instead of copying a program

- **WHEN** the user opens a successful checked result and the Agent replied in ordinary prose
- **THEN** Alan identifies the reviewed program using the corresponding Action and evidence
- **AND** another message containing program text cannot substitute for that result

#### Scenario: Changed input or failed candidate

- **WHEN** a candidate fails or evidence no longer matches the reviewed work
- **THEN** Alan preserves the current binding and explains the gap
- **AND** a new evaluation cannot pass itself off as the earlier observation

#### Scenario: Retain an improvement

- **WHEN** the user accepts a verified change for one use and later undoes it
- **THEN** Alan restores the previous binding without rerunning external actions
- **AND** a different project must supply its own input and permissions

#### Scenario: A selected result becomes hidden

- **WHEN** an edited view excludes the selected object
- **THEN** Alan does not silently target a different object or claim an unknown control identity
- **AND** applicable operations describe the current binding and respect caller authority
