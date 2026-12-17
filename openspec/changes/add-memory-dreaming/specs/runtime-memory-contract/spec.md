## ADDED Requirements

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
