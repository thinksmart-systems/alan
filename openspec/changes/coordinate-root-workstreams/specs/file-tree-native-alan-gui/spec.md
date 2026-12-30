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
