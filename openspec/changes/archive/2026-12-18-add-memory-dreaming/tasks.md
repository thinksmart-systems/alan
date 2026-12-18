## 1. Rollout Export and Watermark

- [x] 1.1 Implement deterministic rollout-to-text exporter in `crates/agent-engine` (`USER:`, `AGENT:`, `TOOL CALL`, `TOOL RESULT`) that skips live writer-locked rollouts, strips thinking/usage noise, and applies `redact_secret_tokens`.
- [x] 1.2 Implement per-store `.dream-state.json` watermark and brief-tracking persistence (`last_dream_at`, processed rollout IDs, `last_brief_local_date`, pending brief highlights), excluded from recallable markdown and updated atomically only after commit success.

## 2. Two-Phase Dreaming Engine and Opportunistic Trigger

- [x] 2.1 Add Analyze phase prompt and bounded `DreamAnalysisPatch` schema operating read-only over one rollout (or `inbox/` batch) and read-only Memory Store, automatically selecting a lightweight `Connection Service` profile when configured under a built-in safety budget.
- [x] 2.2 Add single-writer Organize phase prompt and validator enforcing frontmatter, 100 KB file cap, `[[slug]]` link integrity, `_index.md` maintenance, dated superseding (`was X until <date>`), `CONFLICT:` preservation, and human-edit/`/summary`-tombstone precedence.
- [x] 2.3 Wire atomic commit, `.revisions/` + `alan-memfs` checkpoint snapshots, and `inbox/` drainage so every dream pass is cleanly reversible via `alan memory revert`.
- [x] 2.4 Wire non-blocking, cancellable opportunistic triggering into Alan startup / idle-turn boundaries with quiet thresholds (no ambient daemon).

## 3. Bootstrap Index, Recall, and Morning Alignment Brief

- [x] 3.1 Update `crates/agent-engine/src/prompts/memory.rs` to surface bounded `_index.md` in `## Memory Store Bootstrap` when present, and verify `memory_recall.rs` + `alan-memfs` `recall/<query>` preserve `[[slug]]` links in excerpts.
- [x] 3.2 Implement timezone-aware daily morning brief config (`memory.brief_time`, default `"09:00"` local time, `"off"` to disable) and once-per-day startup presentation that stays silent when no substantive updates or conflicts occurred.
- [x] 3.3 Add minimal troubleshooting escape hatch `alan memory dream [--domain <DOMAIN>] [--dry-run]` in `crates/alan/src/cli/memory`.

## 4. Verification and Delivery

- [x] 4.1 Write behavior-driven tests using `alan-llm --features mock` covering: tool-result ground-truth correction, `CONFLICT:` vs human decision preservation, `inbox/` drainage, prompt-injection containment, cancellation/budget-cap abort with unchanged watermark, morning brief timezone gating + silent no-op behavior, and `alan memory revert` rollback.
- [x] 4.2 Run `just openspec-check`, `just verify`, `just quality`, and `scripts/check-rust-architecture.sh` / `scripts/check-host-source-boundaries.sh`.
- [x] 4.3 Open Draft PR, reach green CI, pass `@codex review`, squash merge, sync delta specs into `openspec/specs/`, and archive to `openspec/changes/archive/YYYY-MM-DD-add-memory-dreaming/`.
