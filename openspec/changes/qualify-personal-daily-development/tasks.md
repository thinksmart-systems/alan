# Tasks

## Product readiness prerequisites

Keep [development trials](../archive/2027-01-02-evolve-alan-development/design.md) in the
pilot cohort. Before formal intake, close the A2 and D1–D2 gaps below,
review the [Node and pnpm preflight](pilot-results.md#phase-6-preflight-on-macos-arm64),
then register each task against the
[frozen plan](frozen-sample-plan.md) before the first model call.

Use the [delivery order](../../../docs/adr/0068-personal-computing-and-composable-intelligence.md#delivery-map)
and [scenario matrix](acceptance-matrix.md#product-regression-scenarios).
Open the scoped changes in sequence. Verify the current main after each merge.

- [x] Record distinct release and candidate identities, run the same checks and retain failures and unsupported cases. See [Step 0 preflight](pilot-results.md#step-0-preflight--2026-12-16).
- [x] Check independent first use (A1, A3, A4) and command and delegation evidence (B1–B2).
- [x] Verify B3 and C1–C3 from the actual desktop against independent runtime and file observations. See [Step 3 verification](../archive/2026-12-21-scope-agent-delegation-and-handoff/verification.md).
- [ ] Verify A2 in Codex and Antigravity separately, including upgrades and disconnect.
- [ ] Calibrate D1–D2 before freezing the formal sample. Keep primary-Agent results separate.

## 1. Delivery bookkeeping and pilot
- [x] 1.1 Verify the merged canonical closure of Linux, installation, repeated development and composer; validate exact deltas, archive references and current disposition receipts. See [post-merge verification](planning-delivery.md#post-merge-verification--2026-10-23).
- [x] 1.2 Freeze a finite pilot plan and isolated Alan/website snapshots; verify the primary website checkout and its deployment remain unchanged. See [frozen-sample-plan.md](frozen-sample-plan.md) and [D2 macOS calibration](pilot-results.md#d2-macos-pnpmnode-calibration--2026-12-25).
- [x] 1.3 Collect real-task interruption and failure evidence through a standard macOS terminal; self-check ledger accounting against every admitted task and retained output. See [the two-task preflight](pilot-results.md); formal sampling is still unstarted.
- [x] 1.4 Freeze numeric budgets, task mix, comparison subset and counting rules before formal qualification; verify pilot outcomes cannot be substituted for formal results. See [frozen-sample-plan.md](frozen-sample-plan.md); formal progress remains `0/50 tasks / 0/14 days`.

## 2. Capability prerequisites and observed fixes
- [x] 2.1 Verify merged project-delegation and continuity deliveries and actual installed binary; keep full-trust evidence in its own cohort. Verified `alan 0.1.11-beta.20261125.27` (`seatbelt`, default `Governed` mode; 0 full-trust runs) across CLI discovery, `--grant` + `--no-resume-update`, `alan project bind`/`status`, `alan workflow draft`, and live interactive PTY (`/help`, `/streams`, `/summary`); see [the 2026-11-25 live beta dogfooding pilot](pilot-results.md#live-beta-dogfooding-pilot--2026-11-25-alan-0111-beta2026112527).
- [x] 2.2 Reproduce top task blockers and UI issues, fix their shared owners through bounded changes, and rerun implicated source/native controls without erasing failures. Reproduced and fixed grant-root trailing `/` rejection in `oneshot_cwd.rs` and Gemini `partialArgs` `"{}": null` container-marker injection in `google_gemini_generate_content/streaming.rs`, preserving original failure records in [pilot-results.md](pilot-results.md#live-beta-dogfooding-pilot--2026-11-25-alan-0111-beta2026112527).
- [ ] 2.3 Verify actual pnpm/Node tasks on macOS and retain existing Linux regression; qualify additional Linux tools only when demanded by a selected task.

## 3. Personal daily-use qualification
- [ ] 3.1 Run at least50 real tasks over two consecutive weeks across both repositories; independently verify effects, terminal behavior and intervention records.
- [ ] 3.2 Run frozen cancel/revoke/recover/no-repeat controls and physical terminal interactions; any unauthorized write, repeated effect or lost work fails the candidate.
- [ ] 3.3 Run the frozen Codex comparison subset, verify identity alignment, and publish missing usage/cost and mismatches explicitly.
- [ ] 3.4 Calculate no-rescue completion, first outcomes, median/P95 interruptions and full accounting; require all gates before a personal daily-use claim.
- [x] 3.5 Verify [five supervised foreground changes](../archive/2026-12-31-qualify-alan-self-hosting/verification.md). No delegation or root fallback was scored.

## 4. Integration and delivery
- [ ] 4.1 Validate strict OpenSpec and applicable source/native checks, complete independent review and current-head CI, and publish qualification boundaries.
- [ ] 4.2 After user merge, verify exact delivered revisions and canonical adoption before archive readiness.

## Workflow follow-up
- Archive only after merged implementation, completed qualification and canonical synchronization; preserve unsuccessful historical evidence.
