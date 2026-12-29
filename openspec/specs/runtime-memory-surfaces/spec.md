# runtime-memory-surfaces Specification

## Purpose
Define runtime memory and handoff surface behavior: agent-authored semantic
continuation summaries, substantive fallback goal selection, coherent fallback
truncation, terminal turn-state refresh, and rollout references when compact
surfaces omit detail.

## Requirements

### Requirement: Rollout Remains Source Of Truth
Memory surfaces SHALL stay compact continuation aids and point to rollouts when detail is omitted.

#### Scenario: Detail exceeds memory budget
- **WHEN** recent conversation detail exceeds the memory surface budget
- **THEN** the memory surface keeps a coherent summary and identifies where to inspect the raw rollout for full detail

### Requirement: Runtime memory surfaces use Agent Process evidence
Current-goal, semantic-memory, fallback, handoff, and daily-note surfaces SHALL derive from Agent
Machine plan state, substantive turns, Agent Process activity, and rollout/checkpoint or file
evidence.

#### Scenario: Memory surfaces refresh after terminal state
- **WHEN** a turn or Agent Process changes durable project state and reaches a known terminal state
- **THEN** generated memory surfaces refresh from that state and its evidence
- **AND** truncation provenance names the source Process, rollout/checkpoint, or file

### Requirement: Project continuity summaries are scoped and user-controlled
Alan SHALL offer bounded project summaries of goals, completed/pending work and verification linked to retained evidence. Users SHALL be able to inspect, correct and delete them. Summary deletion SHALL remove the derived material from recall without silently regenerating it from the same old sources. Durable execution evidence SHALL remain distinct and its retention SHALL be explained. Summaries MUST NOT grant authority or automatically propagate between projects.

#### Scenario: User corrects summary
- **WHEN** a user corrects a generated project summary
- **THEN** the new summary retains user/source provenance and older generated material cannot silently overwrite it

#### Scenario: User deletes summary
- **WHEN** the user deletes derived project continuity material
- **THEN** it is excluded from recall while source evidence is retained separately and explained

#### Scenario: Another project is selected
- **WHEN** the user starts work in a different project
- **THEN** the first project’s summary is not automatically inserted or converted into authorization

### Requirement: Shared project memory enforces read-only child access and Root-owned proposal commits
Child workstreams SHALL mount the bound project's `alan-memfs` Store read-only for BM25 and CJK recall (`recall/<query>`) and SHALL NOT mutate shared project memory directly. Child handoffs MAY include structured `memory_proposals` carrying rollout provenance, which Root SHALL secret-scrub, deduplicate, and commit atomically to `alan-memfs` while preserving user `/summary` inspect, edit, delete, and revision rollback controls.

#### Scenario: Child reads shared memory without direct write access
- **WHEN** a child workstream queries `/mnt/mem/recall/<query>`
- **THEN** it receives ranked shared project memory hits
- **AND** any direct write attempt by the child against shared project `memfs` is denied

#### Scenario: Root commits child memory proposals atomically with provenance
- **WHEN** a child workstream completes with `memory_proposals` referencing its rollout
- **THEN** Root scrubs secrets, deduplicates against existing entries, and commits accepted proposals as a new `memfs` revision with provenance
- **AND** the user can inspect, correct, delete, or roll back the committed summary via `/summary`

### Requirement: Project Inbox surfaces unread scheduled workflow digests
Completed project-bound `alan workflow` runs SHALL append bounded, secret-scrubbed `InboxDigestEntry` records to the project's System Store `inbox/` directory. Root SHALL present unread inbox summaries upon opening the bound project and mark entries digested once acknowledged or dispatched into a workstream.

#### Scenario: Root presents and digests unread workflow inbox entries
- **WHEN** a user starts `alan` in a bound project with unread entries in `inbox/`
- **THEN** Root displays a concise summary of unread workflow digests on startup
- **AND** once the user dispatches or acknowledges an entry, its `digested_at` timestamp is recorded so it is not repeated as unread

### Requirement: Memory Stores maintain a navigable topic index alongside BM25 recall
Consolidated Memory Stores SHALL maintain a root `_index.md` catalog listing linked `topics/<slug>.md` pages (`[[slug]] — summary`) so prompt bootstrap stays compact while deeper subject pages remain discoverable via both index navigation and `alan-memfs` BM25 + CJK recall.

#### Scenario: Topic pages grow beyond top-level bootstrap budget
- **WHEN** dreaming consolidates multiple domain facts into `topics/<slug>.md` pages with `[[other-slug]]` cross-links
- **THEN** `_index.md` lists each active topic page in one concise line grouped by domain
- **AND** prompt bootstrap injects the bounded `_index.md` navigation map without bloating top-level context with full topic bodies

#### Scenario: Recall hit preserves cross-links for follow-up reads
- **WHEN** `memory_recall` or `alan-memfs` `recall/<query>` matches a `topics/<slug>.md` file containing `[[other-slug]]` links
- **THEN** the returned secret-scrubbed excerpt preserves the link identifiers so the Agent Process can read linked pages on demand

### Requirement: Daily morning brief aligns memory changes without routine noise
Routine consolidation passes SHALL stay silent. At most once per local day, on the user's first Alan session on or after a configurable local morning time (defaulting to `09:00` in the user's local timezone), Alan SHALL surface one concise plain-language alignment brief summarizing substantive memory updates and unresolved `CONFLICT:` items since the previous brief, and SHALL remain silent when nothing substantive changed.

#### Scenario: First session after morning brief time with new consolidated updates
- **WHEN** the user starts Alan on or after the configured local `memory.brief_time` (default `09:00` local time) and substantive dream commits or `CONFLICT:` items occurred since `last_brief_local_date`
- **THEN** Alan displays one concise plain-language alignment brief (key updates/corrections and any conflicts to confirm) and marks the current local date as briefed so it does not repeat that day
- **AND** the user may ignore it or correct items naturally in conversation without running memory CLI commands

#### Scenario: Morning brief stays silent when no substantive changes occurred
- **WHEN** the user starts Alan on or after `memory.brief_time` and no substantive memory updates or conflicts were recorded since the previous brief
- **THEN** Alan displays no memory brief and adds no routine digest noise

#### Scenario: User disables brief or rolls back a consolidated change
- **WHEN** the user sets `memory.brief_time` to `"off"` or invokes `alan memory revert` after a dream commit
- **THEN** morning briefs are suppressed when disabled, and every dream commit remains inspectable and reversible through `.revisions/` snapshots and `alan memory revert`

### Requirement: Reflection proposals require explicit human approval before applying
Reflection proposals surfaced from offline dreaming SHALL remain read-only until the user explicitly inspects and approves applying a `SkillPatch` or `UserPreference` change, and `SystemDiagnostic` items SHALL remain diagnostic-only.

#### Scenario: System diagnostic reflection cannot be auto-applied
- **WHEN** dreaming records a `SystemDiagnostic` reflection proposal citing cross-project friction
- **THEN** it is presented solely as an evidence-backed diagnostic note with no automatic mutation of built-in runtime prompts

### Requirement: Independent sessions select memory independently of Root

The Host SHALL select the exact bound project for a durable local session using its validated working grant, primary project mount or local one-shot directory. It SHALL replace the process memory mount and runtime backing together. A directory selector SHALL confer no filesystem grant or Root ledger access. An attached one-shot task SHALL retain its selected PID through completion.

#### Scenario: Local project switch
- **WHEN** a Host bound to A opens independent sessions for A, B and A
- **THEN** each process reads only its selected memory and Root stays on A
- **AND** the open response carries the selected project key so clients can distinguish a later binding at the same path

#### Scenario: No durable local selection
- **WHEN** the session is ephemeral, externally triggered or has no verified project
- **THEN** it receives private volatile memory without durable backing or a project key in its open response

#### Scenario: Automation attaches to a scoped process
- **WHEN** a client attaches as automation to an independent PID
- **THEN** it can inspect at most that process's memory read-only and cannot inherit the operator's multi-domain view

#### Scenario: Project binding or working directory changes
- **WHEN** an old recording has the same mounts but lacks the selected directory and current binding in its history fingerprint
- **THEN** the Host refuses continuation and leaves the original recording untouched
