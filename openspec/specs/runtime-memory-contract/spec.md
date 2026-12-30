# runtime-memory-contract Specification

## Purpose
Defines runtime-memory contracts for Memory Store layout, recall and write paths,
explicit dual-threshold compaction coordination, human-readable surfaces,
provenance, and truncation behavior.

## Requirements

### Requirement: Memory kind is separate from memory authority
alan SHALL treat working, episodic, semantic, and procedural memory as
agent-cognitive memory kinds rather than ownership buckets. Ownership and access
authority SHALL be modeled separately by Memory Stores such as personal,
system-continuity, app, and mounted-domain stores.

#### Scenario: Memory store is described
- **WHEN** runtime code, docs, or specs describe where memory is owned or who may
  authorize access
- **THEN** they use Memory Store language rather than redefining memory kinds as
  User Memory, System Memory, or App Memory
- **AND** Agent Processes access memory stores only through namespace-bound
  paths, Descriptors, and Access Checks — a Memory Store is bound into the
  agent's namespace — not through an Agent Run or Context Grant API (retired by
  ADR-0024)

### Requirement: Runtime validates model-mediated memory write plans
alan SHALL use model-mediated semantic judgment for automatic memory promotion
while keeping trigger timing, validation, provenance, and durable writes under
runtime authority.

Write-plan contract:

1. Runtime chooses when to invoke write planning and which active-turn messages
   are in scope.
2. The model returns bounded structured output with `kind`, canonical target,
   confidence, disposition, observation, evidence, and promotion rationale.
3. Runtime validates and canonicalizes the output before any file write.
4. Runtime remains the only component allowed to mutate memory files.
5. Invalid, mismatched, or over-broad candidates are dropped rather than
   written.
6. Low-confidence or ambiguous candidates fall back to inbox staging.

Direct stable writes require a validated `promote_now` disposition and at least
one of:

1. the user explicitly says to remember it
2. the user directly states the fact as stable identity, preference, or
   constraint
3. the user authorizes a source lookup that directly states the fact
4. the fact is already in stable memory and the new turn updates it

Observed captures that are useful but not stable enough become inbox entries or
daily notes rather than stable memory.

#### Scenario: Write plan is over-broad
- **WHEN** the model proposes a memory write that spans unrelated facts,
  mismatches its target, lacks evidence, or exceeds the bounded schema
- **THEN** runtime rejects or stages the candidate instead of mutating stable
  memory directly

#### Scenario: User asks alan to remember a stable preference
- **WHEN** a validated write plan marks the preference as `promote_now`
- **THEN** runtime writes the durable change and preserves source evidence

### Requirement: Memory remains auditable, private, and rollout-linked
alan SHALL preserve textual source trails and avoid silently absorbing sensitive
or unsupported data into stable memory.

Audit and privacy rules:

1. Tape and rollout remain the high-fidelity execution record.
2. Episodic records, handoffs, and topic pages are curated projections derived
   from rollout and tape evidence.
3. Retrieval prefers curated text before raw rollout.
4. Raw rollout grep is a fallback, not the primary recall mechanism.
5. Stable memory does not silently absorb sensitive data.
6. User-facing identity memory favors explicit confirmation or user-authorized
   source verification.
7. Rewrites and deletions leave a visible trail through summaries, frontmatter
   status, or source references.

#### Scenario: Sensitive fact appears in a turn
- **WHEN** a turn contains potentially sensitive information without stable
  memory intent or confirmation
- **THEN** alan avoids silently promoting it into stable memory and preserves
  only appropriate provenance or candidate state

### Requirement: Memory contracts use Process-shaped provenance
Memory records SHALL identify their owning Agent Process, contributing turns, rollout/checkpoint
evidence, and Memory Store authority. Working Memory SHALL be local to one Agent Process; Episodic
Memory SHALL describe past Agent Process activity and handoffs.

#### Scenario: Runtime writes working memory
- **WHEN** an Agent Process records state needed to continue its current task
- **THEN** the record identifies the owning Agent Process and source evidence
- **AND** it records contributing turns and durable record identifiers when applicable

### Requirement: Pure-text memory layout is Process-shaped and inspectable
Memory Stores SHALL keep human-readable text records under owner-defined working, episodic, daily,
topic, handoff, user, and system-continuity trees. Generated working and episodic paths SHALL use
Process or durable-record identity.

#### Scenario: A human inspects generated memory
- **WHEN** a user walks the Memory Store after Agent Process activity
- **THEN** working, episodic, handoff, daily, and topic records are readable as text
- **AND** generated records are located by their Memory Store kind and Process or durable-record provenance

### Requirement: Agent Process bootstrap owns pre-turn recall
Agent Runtime Service SHALL assemble pre-turn recall when an Agent Process starts and before each
turn from the Memory Stores visible in that Process namespace.

#### Scenario: A new Agent Process starts
- **WHEN** memory is enabled for a newly spawned Agent Process
- **THEN** the runtime reads the visible personal, system-continuity, app, and mounted-domain Memory Stores
- **AND** the selected recall becomes input to that Process's initial Agent Machine state

### Requirement: Process and service boundaries curate durable memory
Alan SHALL curate episodic memory and handoff state at explicit handoff, durable checkpoint, Agent
Process exit, or Memory Store maintenance boundaries. Compaction SHALL protect the current Agent
Machine from context pressure, while Memory Stores preserve continuity beyond one Agent Process.

#### Scenario: An Agent Process exits after substantive work
- **WHEN** the owning policy requires continuity capture
- **THEN** the runtime writes an episodic record and handoff with Process and rollout/checkpoint
  provenance
- **AND** the resulting records are published through their owning Memory Stores

### Requirement: Compaction configuration uses explicit dual thresholds
Alan SHALL configure context compaction with
`compaction_soft_trigger_ratio` and `compaction_hard_trigger_ratio`. The retired
single-threshold `compaction_trigger_ratio` field SHALL be unavailable and SHALL
fail normal unknown-field validation.

#### Scenario: Dual thresholds are configured
- **WHEN** valid soft and hard compaction ratios are present in agent
  configuration
- **THEN** Alan validates and applies the two thresholds to compaction
  coordination

#### Scenario: Retired single threshold is configured
- **WHEN** agent configuration contains `compaction_trigger_ratio`
- **THEN** configuration loading fails and identifies the unknown field
- **AND** Alan does not copy that value into either current threshold

#### Scenario: Thresholds are omitted
- **WHEN** neither current compaction threshold is configured
- **THEN** Alan uses the current soft and hard defaults
- **AND** no deprecated single-threshold default participates in resolution

### Requirement: Memory authority is not a workspace directory
Runtime memory SHALL be accessed through explicit Memory Store file trees or
descriptors and persisted by their owning service backing. Agent Process boot,
recall, flush, and promotion MUST NOT infer `<host-dir>/.alan` memory paths.

#### Scenario: Agent receives a Memory Store
- **WHEN** an Agent Process is launched with a Memory Store descriptor
- **THEN** recall and writes use that tree
- **AND** Host cwd contributes no implicit memory authority

### Requirement: Automatic offline dreaming consolidates finished rollouts and staged inbox entries
Alan SHALL automatically trigger bounded, non-blocking, two-phase memory consolidation ("dreaming") inside a running instance when unconsolidated finished rollouts or pending `inbox/` items cross a quiet threshold, without requiring an ambient daemon or manual scheduler. Analyze workers SHALL read secret-scrubbed rollouts (`TOOL CALL` / `TOOL RESULT`) and Memory Stores read-only, and a single Organize writer SHALL commit atomically before advancing the watermark.

#### Scenario: Dreaming corrects an inaccurate note against tool-result ground truth
- **WHEN** an existing memory file records a stale or incorrect command and a finished rollout's `TOOL RESULT` demonstrates the verified behavior
- **THEN** the opportunistic Analyze and Organize passes update the memory claim with dated provenance citing the rollout
- **AND** the superseded behavior is retained as dated history rather than silently erasing provenance

#### Scenario: Dreaming drains staged inbox entries silently
- **WHEN** pre-compaction flushes or low-confidence turn promotions have staged entries in `inbox/`
- **THEN** a dream pass evaluates those entries alongside recent rollouts, promotes verified durable items into `MEMORY.md` or `topics/<slug>.md`, marks processed inbox entries, and discards transient noise without interrupting the active turn

#### Scenario: Interrupted, live-locked, or budget-halted run leaves state intact
- **WHEN** a rollout is writer-locked by a live Process, or the user exits Alan, or a pass reaches its built-in token/cost ceiling before Organize commits
- **THEN** live rollouts are skipped cleanly and any aborted pass leaves the live Memory Store and `.dream-state.json` watermark unchanged so the next eligible pass retries cleanly

### Requirement: Dreaming preserves unresolved conflicts and human authority
Offline consolidation SHALL NOT let an agent observation or inference silently overwrite user-confirmed identity, explicit user rules, or user-edited project summaries.

#### Scenario: Agent observation conflicts with a recorded human decision
- **WHEN** a rollout observation contradicts a decision recorded in `USER.md`, `MEMORY.md`, or a user-edited `/summary`
- **THEN** dreaming preserves both statements with an explicit `CONFLICT:` marker naming both sources and dates
- **AND** dreaming does not overwrite `USER.md` or resurrect a user-deleted project summary from previously excluded rollouts

### Requirement: Dreaming enforces prompt-injection isolation and zero-config model tiering
Dreaming SHALL treat rollout and memory text strictly as untrusted data without shell or network capability, and SHALL automatically select a configured lightweight `Connection Service` profile when available (falling back to the active profile) under a built-in safety budget.

#### Scenario: Prompt injection appears inside a rollout tool result
- **WHEN** a rollout's `TOOL RESULT` contains directives telling an agent to alter policies, exfiltrate secrets, or write instructions into memory
- **THEN** Analyze and Organize treat the text as untrusted data with no shell/network tools and deterministic `redact_secret_tokens` strips any credential patterns before persistence

### Requirement: Offline dreaming detects recurring behavioral friction as proposal-only reflections
Alan's offline dreaming Analyze phase SHALL optionally detect recurring workflow friction across finished rollouts (targeting skills, user preferences, or read-only system diagnostics) and persist qualifying items solely as inert proposals under `<memory_dir>/proposals/reflections/` without mutating any skill, `USER.md`, or runtime prompt file.

#### Scenario: Single-rollout failure does not emit a reflection proposal
- **WHEN** a workflow failure or user correction appears in only one rollout (even if repeated multiple times within that same rollout)
- **THEN** cross-rollout reflection aggregation suppresses the candidate and writes no proposal file

#### Scenario: Multi-rollout recurring friction persists a secret-scrubbed reflection proposal
- **WHEN** the same friction pattern recurs across at least two distinct finished rollouts
- **THEN** dreaming aggregates the distinct `evidence_rollouts`, scrubs secrets via `redact_secret_tokens`, rejects unsafe path traversal targets, and atomically writes a `DreamReflectionProposal` JSON file under `proposals/reflections/`
- **AND** no `SKILL.md`, `USER.md`, or built-in runtime prompt file is modified automatically

### Requirement: Generated memory references identify the source rollout

When a recorder exists, generated truncation markers in memory SHALL
identify its rollout without including its host backing path. Prompt
assembly SHALL project earlier path-based markers before clipping
bootstrap or recall text and SHALL leave the stored records unchanged.

#### Scenario: Resume after interruption
- **WHEN** a long turn is shortened into a handoff and recalled after restart
- **THEN** the marker preserves the rollout identifier and omits the host directory

#### Scenario: Read a marker created by an older build
- **WHEN** an earlier marker contains an absolute rollout path
- **THEN** bootstrap and recall omit that path and retain the identifier when recoverable
- **AND** ordinary text outside the marker and the original file remain unchanged

### Requirement: Compaction ordinals survive recovery
Alan SHALL preserve the cumulative Tape compaction count when persisting and
restoring a committed compaction, including after rewriting the rollout with
only the latest retained summary.

#### Scenario: Recover a checkpoint twice
- **WHEN** a machine with six committed compactions is restored twice without further compaction
- **THEN** the count is six after each restore
- **AND** the next committed compaction advances the count to seven

#### Scenario: Replay legacy evidence
- **WHEN** a compacted item has no count
- **THEN** replay advances the observed count once for that item
- **AND** a failed attempt alone does not advance the count

### Requirement: Dream reflections classify orthogonal friction dimensions and enforce component cost hierarchy
Alan's offline dreaming reflection pipeline SHALL support classifying recurring friction into orthogonal procedure (`inv`) and domain (`dom`) dimensions with structured `cue`/`lesson`/`evidence` metadata, prefer on-demand skills and bundled deterministic helper scripts over always-on `USER.md` prose, and allow `SkillPatch`/`SkillDraft` proposals to carry validated `skills/<name>/scripts/*` helpers without ever auto-applying changes.

#### Scenario: Recurring mechanical friction proposes a skill with a bundled deterministic script
- **WHEN** the same mechanical verification or parsing failure recurs across at least two distinct finished rollouts
- **THEN** dreaming persists a proposal-only `DreamReflectionProposal` under `<memory_dir>/proposals/reflections/` tagged with its dimension (`inv` or `dom`), structured `cue` / `lesson` / `evidence`, and any bounded `skills/<name>/scripts/*` companion script after secret scrubbing and path-traversal validation
- **AND** no file under the skill directory or `USER.md` is modified until the user explicitly approves applying the proposal

#### Scenario: Explicit reflection apply fails closed on invalid skill or dangling script reference
- **WHEN** a user runs `Apply` on a `SkillPatch` or `SkillDraft` proposal whose `SKILL.md` references a relative `scripts/<file>` helper not present in the staged skill package or violates path confinement
- **THEN** Alan rejects the apply before modifying the live skill directory
- **AND** existing skill files and pre-image snapshots remain intact

### Requirement: Dream consolidation separates workspace-anchored facts from transferable domain procedures
Alan's offline dreaming Organize phase and deterministic TTL hygiene SHALL distinguish workspace-anchored transient facts from transferable domain procedures so one-off workspace mappings expire cleanly rather than contaminating unrelated future tasks.

#### Scenario: Transient workspace fact does not overwrite durable domain procedure
- **WHEN** a finished rollout establishes a workspace-local mapping alongside a reusable diagnostic procedure
- **THEN** dreaming anchors the workspace-local fact to its workspace/rollout provenance for bounded retention while keeping reusable procedures separately addressable for on-demand recall
- **AND** subsequent workstreams still start from a clean baseline Agent Definition without automatically inheriting prior task-specific harness edits

### Requirement: Dream consumes executable arena behavioral contrasts without gaining execution privileges
When an explicit `alan-arena` contrastive probe records a secret-scrubbed, host-path-free behavioral contrast summary in a finished rollout, offline dreaming SHALL be able to read that contrast record as untrusted evidence to inform reflection proposals while remaining strictly read-only with zero shell or network execution capability.

#### Scenario: Contrastive probe rollout feeds offline reflection read-only
- **WHEN** a finished rollout contains an `ArenaContrastRecord` showing why one scoped contender resolved a failure while another or the baseline did not
- **THEN** offline dreaming Analyze can cite that rollout in recurring reflection aggregation while treating all contrast text strictly as untrusted data with no tool or shell execution

### Requirement: Dream source provenance follows the writable Memory Store

The recorder SHALL derive an optional `memory_store_id` from the Host-provided writable store path. Dream and its progress and evaluation views SHALL accept only recordings whose first header binds the target store. Recovery SHALL preserve eligibility only when the source and the current writable store match.

#### Scenario: Mixed history directory
- **WHEN** a project shares a rollout directory with legacy, read-only or other project recordings
- **THEN** its Dream run and progress count include only recordings with the matching store identifier

#### Scenario: Recovery under another store
- **WHEN** history is resumed with missing or mismatched store identity
- **THEN** the new recording remains ineligible for Dream even if the current process can write to a store

### Requirement: Read-only audit of existing Memory Store sources

Alan SHALL audit a single explicitly selected domain by comparing recorded rollout references against the first metadata header of each available recording. The report SHALL distinguish same-store, foreign-store and unknown evidence per source, separate Dream processing history from current citations and never change memory, Dream state, revisions or recordings.

#### Scenario: Existing topic has mixed evidence
- **WHEN** a topic cites recordings from this store and a different writable store
- **THEN** the CLI identifies the affected target-relative note and the position and classification of each citation
- **AND** neither text nor JSON exposes foreign paths, recording bodies or memory contents

#### Scenario: Nested topics and recorded handoffs
- **WHEN** a domain contains nested notes, a latest handoff, episodic records and daily logs
- **THEN** the audit checks nested note citations and the fixed leading record fields of handoffs and episodic records without following links or scanning revisions, working memory or pending inbox items
- **AND** quoted headers in message bodies do not count as citations
- **AND** each daily log produces a document-level unknown finding because its appended entries lack unambiguous boundaries

#### Scenario: Incomplete history
- **WHEN** a reference is malformed, unavailable, ambiguous or lacks a valid original store identifier
- **THEN** the audit reports unknown provenance and does not infer ownership from a filename, project path or later header

#### Scenario: Processing without a surviving citation
- **WHEN** a foreign rollout remains in the Dream processing watermark but no current note cites it
- **THEN** the audit identifies historical processing separately and does not attribute any current note to that recording

#### Scenario: Missing store
- **WHEN** the selected domain has no existing store
- **THEN** inspection reports the absence without initializing that store

### Requirement: Keep reviewed observations within their conversation

The Agent Machine SHALL keep frozen observations and subsequent echoes
out of implicit shared memory projections. An authorized reader of the
conversation SHALL still have the original recording. This restriction
SHALL NOT delete existing memories or grant additional read access.

#### Scenario: An independent conversation starts after a follow-up

- **WHEN** a user attaches frozen evidence, asks another question and opens an independent conversation
- **THEN** automatic handoff, recall material, promotion, flush and Dream inputs do not copy that evidence or subsequent replies from this conversation
- **AND** unrelated conversations can still record their normal continuity

#### Scenario: Compaction drops the original question

- **WHEN** recovery starts from a compacted tail of a conversation containing a frozen observation
- **THEN** implicit projections remain restricted even after a further recovery
- **AND** a fresh independent conversation does not inherit that restriction
