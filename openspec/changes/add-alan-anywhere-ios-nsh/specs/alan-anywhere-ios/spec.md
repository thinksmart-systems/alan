## ADDED Requirements

### Requirement: Native nsh iOS companion operates strictly over remote aP with isolated platform hooks
`apps/alan-ios` SHALL run on `nsh` (`nsh-ui-sdk`) with an embedded pure-Rust
Iroh + `alan-ap` client and no private database or non-`aP` semantic API. All
iOS integrations (APNs, Keychain/biometrics, QR camera, voice, lifecycle) SHALL
stay isolated in `platform_ios`, suspending transport on background and
reattaching `leases/` on foreground without replay.

#### Scenario: Foreground return recovers live Workstream state without replay
- **WHEN** `alan-ios` is backgrounded by iOS and reopened later within the lease window
- **THEN** `platform_ios` triggers Iroh reconnection and `leases/` reattachment over `/srv/remote-access`
- **AND** active Workstream streams resume from caller-held offsets without replaying prior turns or commands

### Requirement: Biometric-confirmed paired mobile device holds Owner Human Yield authority
A paired `alan-ios` device backed by a hardware-protected Keychain Ed25519 key
and explicit `owner_mobile` authorization in the host allowlist SHALL be
permitted to resolve ADR-0071 human-only Yields (approvals and Host Mount
grants) after local FaceID/TouchID confirmation. Automated external delegates
SHALL remain barred from human-only Yields.

#### Scenario: Approving a human-only Yield from iPhone requires biometric confirmation
- **WHEN** the user taps Approve on a blocking Host Mount or approval Yield card in `alan-ios`
- **THEN** `alan-ios` prompts for FaceID/TouchID confirmation before committing `requests/<id>/response` over `aP`
- **AND** cancelling biometric confirmation leaves the Yield pending, retains its draft and sends no write to the host

### Requirement: Zero-account stateless APNs wake bridge delivers content-free Yield alerts
When a host with a paired `alan-ios` device encounters a blocking Yield or
ADR-0070 Proposal, it SHALL send a minimal, content-free wake signal through a
stateless APNs wake bridge using only the per-pair APNs device token and wake
secret exchanged during QR pairing. The wake bridge SHALL store no user
accounts or conversation state and SHALL receive no plaintext prompts, diffs,
or repository paths.

#### Scenario: Backgrounded iPhone wakes on Yield and fetches evidence end-to-end over aP
- **WHEN** a Workstream on the host Mac enters a blocking Yield while the paired iPhone is locked
- **THEN** the host dispatches a content-free wake signal via the stateless APNs bridge to wake the iPhone
- **AND** tapping the notification opens `alan-ios` to that Yield and loads full diff/evidence directly from the Mac over encrypted Iroh `aP`

### Requirement: Mobile HITE workflows support Yield triage, Workstream steering, and voice/text Quick Capture
`alan-ios` SHALL present three primary mobile workflows backed by `aP`: Yield
triage cards with evidence previews, active Workstream status with Guidance and
Interrupt/Takeover actions, and Quick Capture allowing voice or text task
dispatch to the current workstation's Root Agent or a chosen authorized live
project Workstream. Home SHALL distinguish named work from ad hoc Agent
executions and preserve access to pending decisions, drafts and receipts.

#### Scenario: The workstation is ready but no work has started
- **WHEN** Root is idle and has no content, draft, delegation or pending decision
- **THEN** Home offers direct input without listing Personal as a task
- **AND** a confirmed missing model remains visible

#### Scenario: Remote execution has no project ledger
- **WHEN** the attached namespace offers live Agent identities without a project ledger
- **THEN** Home uses the stream name for named work and otherwise shows the role or process identifier
- **AND** a matching display name never redirects input or implies permission to resume old work

#### Scenario: The destination disappears
- **WHEN** the current snapshot cannot resolve the selected destination or the default Root
- **THEN** submitting the draft retains it and reports that nothing was sent
- **AND** a subsequent refresh does not resubmit the draft

#### Scenario: User dispatches a voice task from iPhone into a project Workstream
- **WHEN** the user dictates a task in Quick Capture, selects an authorized project Workstream, and submits
- **THEN** `alan-ios` writes the structured input to the target Agent's `io/input` over `aP`
- **AND** the task executes inside that Workstream's existing sandbox and Host Mount Grants without broadening authority

### Requirement: Workstation continuity on mobile
The mobile client SHALL let the user inspect recent conversation messages and
browse the paired workstation's scoped Root history. A history selection SHALL
require separate confirmation before replacing the shared Root. The client
SHALL preserve the distinction between a queued request, a new live session
and a recovery with verified provenance.

#### Scenario: Another device switches the active Root
- **WHEN** a typed or dictated draft points to the previous Root and its Process changes on the same Host boot
- **THEN** the client keeps the draft and requires an explicit destination choice
- **AND** it closes stale detail routes without writing the draft

#### Scenario: Viewing work started elsewhere
- **WHEN** a user asks to see recent messages on a live Process
- **THEN** the client reads a bounded window of conversation messages from the workstation
- **AND** reading them does not advance local output cursors or manufacture delivery receipts

#### Scenario: Restore a saved session
- **WHEN** a user confirms that switching will affect all clients of this workstation
- **THEN** the client checks the live Root, project scope, idle state, pending work and selected session again
- **AND** it refuses a switch if the checks fail or local input remains unfinished

#### Scenario: Check a late or incomplete handoff
- **WHEN** receipt of a switch is uncertain
- **THEN** checking the outcome only reads the workstation
- **AND** a new Root without a verified source is displayed as a session change with unknown provenance
