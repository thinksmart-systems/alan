## Decisions

### 1. Zero-config opportunistic triggering (no ambient daemon)

Users should not have to install cron jobs, run maintenance subcommands, or choose internal model profiles for memory to stay accurate. Consistent with Alan's foreground-owned lifecycle (ADR-0061, ADR-0064), dreaming runs opportunistically inside a live Alan instance with no ambient background daemon:
- On domain startup or during idle pauses between turns, runtime checks a store-local `.dream-state.json` watermark (stored outside recallable markdown).
- Consolidation triggers automatically and non-blockingly only when eligible unconsolidated work crosses a quiet threshold (e.g., at least 3 finished rollouts, or at least 24 hours elapsed since `last_dream_at` with new finished rollouts or pending `inbox/` items).
- Each pass processes a bounded small batch under a built-in conservative token/cost cap and carries a `CancellationToken`: if the user exits Alan mid-pass, consolidation cancels cleanly without mutating the live Memory Store or advancing the watermark.
- Model selection requires zero user flags: runtime prefers a configured lightweight/fast `Connection Service` profile when available and otherwise reuses the active profile.

### 2. Single-writer atomic consolidation over `alan-memfs` and `.revisions/`

Alan already owns `alan-memfs` (`commit_files_atomic`, `ReadOnlyMemFs`, 64-revision content-addressed history) and store-local `.revisions/` snapshots. Dreaming uses strict two-phase separation to avoid concurrent write races and placeholder stubs:
- **Analyze phase (read-only, parallelizable)**: Each analyzer reads one finished, secret-scrubbed rollout (rendered deterministically as `USER:`, `AGENT:`, `TOOL CALL <name>:`, `TOOL RESULT (<name>):`, skipping live writer-locked rollouts and thinking/usage noise) or a bounded batch of pending `inbox/` entries, plus a read-only view of the target Memory Store. Analyzers hold no write tools against live memory, no shell, and no network access, and emit a bounded `DreamAnalysisPatch` into an ephemeral per-run staging directory.
- **Organize phase (single-writer, exclusive)**: One organizer merges staged patches and pending `inbox/` items, enforces a 100 KB per-file cap, updates `topics/<slug>.md` with `[[slug]]` cross-links, rebuilds `_index.md`, resolves temporal superseding, and preserves unresolved conflicts. Runtime validates the output, applies `redact_secret_tokens`, snapshots modified files in `.revisions/`, and commits atomically via `commit_files_atomic` (or atomic temp-file rename for on-disk stores).

### 3. Temporal superseding, conflict preservation, and human precedence

- **Temporal superseding**: When a newer rollout's `TOOL RESULT` supersedes an older observation of the same fact, keep the current value and retain dated history (`was X until <date>, per rollout <id>`).
- **Explicit conflicts**: When two sources disagree without clear chronological resolution — or whenever an agent observation contradicts a human-stated rule in `USER.md`, `MEMORY.md`, or a user-edited `/summary` — keep both claims with a `CONFLICT:` annotation naming both sources and dates.
- **Human edit/delete protection**: Dreaming never overwrites `USER.md` without an explicit user statement and never resurrects user-deleted `/summary` entries from previously excluded rollouts.

### 4. Wiki navigation + BM25 recall (`_index.md` + `topics/<slug>.md`)

- Topic files under `topics/<slug>.md` carry YAML frontmatter (`name`, `description`, `updated_at`, `source_rollouts`), concise current-state facts (no first-person session narration), inline `[[other-slug]]` links, and a 100 KB cap.
- `_index.md` at the Memory Store root provides a domain-grouped catalog (`[[slug]] — one-sentence summary`).
- Prompt bootstrap (`crates/agent-engine/src/prompts/memory.rs`) surfaces bounded `_index.md` alongside compact `USER.md`, `MEMORY.md`, and `handoffs/LATEST.md`, replacing reliance on blind 2,000-char head/tail truncation of an ever-growing `MEMORY.md`.
- `memory_recall.rs` and `alan-memfs` `recall/<query>` continue to rank `topics/` via pure-Rust BM25 + CJK while preserving `[[slug]]` links inside returned excerpts.

### 5. Daily morning alignment brief (timezone-aware, silent when empty)

Routine consolidation runs silently with no per-run notifications. To keep the user aligned without turning memory into a chore, Alan provides at most **one concise morning brief per local day**:
- **Timing**: Configured by a single optional setting (`memory.brief_time`, default `"09:00"` in the user's local system timezone; settable to another `HH:MM` or `"off"`). Because there is no ambient daemon, Alan checks local time on the first session start on or after `brief_time` whenever `last_brief_local_date < today`.
- **Silence on no-op**: If no substantive memory updates, corrections, or `CONFLICT:` items accumulated since `last_brief_at`, Alan records today as briefed and shows nothing.
- **Format & in-flow correction**: When changes exist, Alan renders a short, plain-language summary (at most 3–5 concise bullets of key updates/corrections plus any unresolved `CONFLICT:` items). The user can ignore it and proceed normally, or reply directly in natural language to correct or discard any item; `last_brief_local_date` advances once presented so it is never repeated that day.

### 6. Prompt-injection defense and progressive disclosure

- Rollouts, tool results, and existing memory files are treated strictly as untrusted data. Analyze and Organize run without shell or network access and strip credentials deterministically with `redact_secret_tokens`.
- Consuming Agent Processes continue to mount shared project memory read-only (`ReadOnlyMemFs`).
- For rare manual inspection or troubleshooting, users retain existing `/summary` and `alan memory show|revert`, plus a minimal escape-hatch `alan memory dream [--domain <DOMAIN>] [--dry-run]` command that is never required in normal daily use.

## Recovery & Migration

- Existing Memory Stores without `_index.md` or `.dream-state.json` remain fully readable; the first opportunistic dream pass initializes `.dream-state.json` with a bounded default lookback window (14 days).
- Interrupted, cancelled, or budget-halted passes leave the live Memory Store, `.dream-state.json`, and `last_brief_local_date` untouched and clean up temporary staging files.
- Every consolidated commit snapshots prior versions into `.revisions/` (and `alan-memfs` checkpoint roots) so any change remains reversible via `alan memory revert`.
