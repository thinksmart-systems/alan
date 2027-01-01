## ADDED Requirements

### Requirement: Root conversation surfaces actionable decisions
The desktop SHALL surface a pending decision within Root without a new user turn, preserve the draft and validate the original target before answering.

#### Scenario: Two live project requests
- **WHEN** the user inspects one request from Root while two projects need decisions
- **THEN** repeated observations produce one actionable entry for that request
- **AND** an explicit answer affects only the selected request, leaving the draft and other request intact

#### Scenario: Stale or incomplete observation
- **WHEN** the request changes or its owner is no longer available
- **THEN** an old selection cannot answer the replacement or establish that the work is clear

#### Scenario: Return before the intermediate Agent responds
- **WHEN** the user moves from A to B and back to A before B publishes a snapshot
- **THEN** the desktop can show A’s cached conversation but must wait for an observation of the current focus before enabling its controls
- **AND** an answer in transit cannot target a waiting request on another Host, even when the request text and local identifier match

#### Scenario: Cold Root and two project replies
- **WHEN** a newly recorded Root has accepted no inputs
- **THEN** the Machine publishes an initial known empty queue without waiting for a user turn
- **AND** a missing observation or replay without queue evidence stays unknown
- **WHEN** the user answers two identically titled project prompts in Root
- **THEN** the native editor preserves Root's draft and focus
- **AND** a successful write alone cannot show a reply
- **AND** Root may preview a settled reply from the live authorized Agent only when the owner marks a final assistant response on Tape and reports successful input completion for the same original submission
- **AND** tool-call commentary, failed or cancelled inputs, missing completion evidence and older unmarked Tape records cannot supply that preview
- **AND** dismissing the preview changes neither Tape

#### Scenario: Host and desktop use different project stores
- **WHEN** the Host cannot confirm the desktop's project binding for a pending scoped session
- **THEN** Root withholds inline review and replies and directs the user to Monitor without exposing the prompt

### Requirement: Recover reviewed project replies without replay
Root SHALL retain bounded references to reviewed durable project decisions and recheck the original recording under the current binding before displaying a historical result.

#### Scenario: Desktop and Host restart
- **WHEN** the user has answered two same-title requests from independently bound projects in Root and the desktop reopens with the same or a restarted Host
- **THEN** Root identifies each historical result by the authorized project scope, original recording and submission
- **AND** only a confirmed answer, successful completion and matching final response can establish a reply
- **AND** recovered items cannot issue writes, start work, resume a Process or invoke a model
- **AND** a dismissed item stays dismissed on the next launch

#### Scenario: Interrupted or unverifiable work
- **WHEN** delivery is uncertain, the recording is missing, the owner has no final response or the original project scope can no longer be verified
- **THEN** the desktop indicates verification is unavailable without showing unverified text or silently repeating the answer
- **AND** a reused PID or a later reply cannot satisfy the old request

### Requirement: Launch independent project work from Root
The desktop SHALL offer an explicit reviewed start for a fresh scoped Workstream on a directly bound project at the selected local Host. The Host SHALL narrow the grant to the approved directory and send the exact goal only to that new Process.

#### Scenario: Parallel project goals
- **WHEN** a user selects and confirms two destinations and goals from Root
- **THEN** the desktop shows each canonical path and governed read/write access before starting
- **AND** Root keeps its focus, draft and Tape through both starts, same-title answers and verified replies

#### Scenario: Changed or repeated start
- **WHEN** the goal changes after review or the selected Host, binding, directory or authority no longer matches
- **THEN** withhold the old start and require a fresh review
- **AND** a repeated submission ID cannot launch another Process or repeat work on that boot
- **AND** an unconfirmed response cannot trigger an automatic retry or a fallback to another destination

### Requirement: Root attention reflects pending decisions
The desktop SHALL derive user attention from observed requests independently of external client access and preserve the selected work during inventory changes.

#### Scenario: A read-only client is present at restart
- **WHEN** a live external attachment is waiting for write delegation and no request exists
- **THEN** the client remains discoverable with its owner controls, contributes no pending decision and does not reveal Monitor

#### Scenario: A question appears on an observed Agent
- **WHEN** the client remains read-only while the Agent issues a real request
- **THEN** show the pending Agent once across repeated observations and recover the request from its original evidence after a gap
- **AND** answering clears the pending indication without changing delegation, moving the draft or replaying work

### Requirement: Revalidate unanswered requests against original evidence
A desktop SHALL use the current Host's confirmed dispatch receipt for live project questions and SHALL NOT send a previous boot's answer to a new Process.

#### Scenario: Same Host, missing desktop association
- **WHEN** the desktop reconnects during two identically titled requests
- **THEN** each launch lookup requires its original boot, unique active submission, live grant, project key and directory identity
- **AND** lookup does not create work, grant access or disclose the goal

#### Scenario: Host replaced with a question outstanding
- **WHEN** the original scoped recording ends at an unanswered single text question
- **THEN** verify the recording against today's binding, input and request before offering a continuation
- **AND** only a fresh reviewed message and new grant may start a Process from that recording
- **AND** never recover a permission, a previous response or an uncertain delivery as a new decision

### Requirement: Choose the execution owner from Root
The local desktop SHALL handle `/delegate <goal>` in the composer, using the existing Workstream and project review flows.

#### Scenario: Pick the current owner
- **WHEN** a current named checkpoint is available
- **THEN** offer continuation with the exact checkpoint and task, without changing the active conversation
- **AND** a stale selection cannot launch an alternative

#### Scenario: Independent goal or cancelled review
- **WHEN** the user selects a bound project
- **THEN** require review of the destination, access and exact goal
- **AND** cancellation keeps the draft and creates no Agent

### Requirement: Retain unacknowledged project results at Root
A confirmed local project launch SHALL retain its own bounded reference, including when the launch continues interrupted history. Only a verified result may supply a preview. A reference SHALL NOT include the goal, an answer, the result text or a mount capability.

#### Scenario: Direct completion or continuation without a decision
- **WHEN** a project returns a final answer without asking a question and the desktop reopens before dismissal
- **THEN** the current binding, exact recording, individual dispatch, matching final digest and successful terminal record must all agree
- **AND** a continuation uses its new submission and recording, never the interrupted input
- **AND** after a Host restart the same result is still available until dismissed, without calling a model
- **AND** dismissing one project result leaves other results available

#### Scenario: A decision arrives during launch
- **WHEN** a question or answer has already been recorded for the same submission
- **THEN** a late launch receipt cannot replace it or bypass decision evidence

### Requirement: Select a named owner when composing a task in Root
The native Root composer SHALL offer the existing review for a uniquely addressed project or resumable Workstream without requiring a command, a destination picker or a focus change.

#### Scenario: Independent project work in two similarly named folders
- **WHEN** a user addresses one bound project with enough directory components to identify it
- **THEN** review the current folder, authority and complete original goal in Root
- **AND** require confirmation and retain the verified reply across desktop and Host restarts

#### Scenario: Continue by name
- **WHEN** an instruction names an available Workstream on the same Host
- **THEN** review its exact checkpoint and refuse confirmation if it changes

#### Scenario: Insufficient evidence
- **WHEN** an addressed request has no unique eligible owner or contains attachments
- **THEN** keep the draft and do not send the work or create a Process
- **AND** leave ordinary conversation, explicit commands and steering on their existing paths
