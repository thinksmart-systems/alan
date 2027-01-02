# Delivery checklist

The planning PR ships no implementation. Start at 9.1. Record evidence and
remaining gaps for each implemented slice before marking it complete.

## P9 · One goal

- [x] 9.1 Freeze the labeled corpus and thresholds in [qualification](design.md#qualification-and-rollback). Run the current rules offline and report the baseline, including refusals and incorrect proposals. Evidence: [p9-freeze.v1.json](p9-freeze.v1.json), [p9-corpus.v1.json](p9-corpus.v1.json), [p9-thresholds.v1.json](p9-thresholds.v1.json), and [p9-baseline.md](p9-baseline.md) (`16/52` positive single-goal accuracy, `5` wrong proposals, `33` missed dispatches, `1` unnecessary clarification, `0` side effects); candidate comparison and runtime wiring remain in 9.2–9.4.
- [x] 9.2 Compare bounded candidate proposals in shadow mode. Prove no effects and preserve exact addresses, manual control, attachments, explicit overrides and steering. Review qualification before enabling any new route. Evidence: [p9-shadow-qualification.md](p9-shadow-qualification.md) (`52/52` positive single-goal accuracy, `12/12` clarification recall, `0` misroutes, `0` authority violations, `0` shadow side effects); live autonomous dispatch remains disabled pending 9.3.
- [x] 9.3 Wire one approved goal to existing owner, checkpoint or fresh-project flows. Verify true read-only execution, stale review, grant revocation, duplicate delivery and cancellation. Evidence: `alan-os-host` `local::sessions::` (`3/3`), `alan-gui` `delegation::` (`22/22`) and full lib suite (`653` prior + `1` new escalation regression), plus real Host + native GUI `scripts/harness/product_attention.mjs` (`inline`, `interrupted`, `direct`, `natural`, `autonomous`, `noFinal`, `unbound`, `monitor`) verifying narrowed read-only mounts (`<grant_id>.ro`), concurrent read/write coexistence, escalation refusal, revocation reply withholding, non-replay, and GUI/Host restart recovery; isolated write qualification remains in 9.4.
- [ ] 9.4 Qualify isolated writes, handoff and reclamation on real repositories with dirty files, aliased paths, contention, a changed destination, disk exhaustion and live users.

## P10 · Multiple goals

- [ ] 10.1 After 9.3, distinguish two explicit read goals from one reference and an ambiguous target. Review the proposed split and each authorization in Root.
- [ ] 10.2 Check budgets, leases, execution limits and reply slots before dispatch. Stage excess work without evicting unacknowledged results.
- [ ] 10.3 After 9.4, exercise independent edits and verified single-direction dependencies. Reject cycles and conflicting writers.
- [ ] 10.4 Restart between submissions and after partial completion. Verify individual cancellation, group cancellation and selective retry without replay.
- [ ] 10.5 Aggregate outcomes with separate original evidence and acknowledgements. Reopen after acknowledging one result.

## P11 · Verify and correct

- [ ] 11.1 Pin applicable completion criteria and prohibited operations. Use these criteria in P9 and P10 fixtures.
- [ ] 11.2 Compare claims with actual files, tested revisions and required external receipts. Exercise false success, skipped checks, late edits, wrong destination and revoked evidence.
- [ ] 11.3 Verify bounded repair and independent recheck, including a restart between attempt and verdict. Preserve unknown effects.
- [ ] 11.4 Report each unresolved requirement and evidence gap in Root. Never accept incomplete work or acknowledge it for the user.

## P12 · Attention

- [ ] 12.1 Replay duplicate, reordered and missing events. Count false alarms, misses, delay and idle inference.
- [ ] 12.2 Group normal progress. Resolve the selected original question in Root without changing an unrelated draft or opening Monitor.
- [ ] 12.3 Exercise snooze, cancellation, acknowledgement and a same-title replacement across disconnect and restart.
- [ ] 12.4 Verify that standing intent alone starts no watcher or schedule. Keep any opt-in pilot in the [separate observation change](../add-proactive-workstream-observation/tasks.md).

## Verification and delivery

- [ ] For each runtime slice exercise the real Host and native GUI with a scripted provider, both valid and blocked paths, GUI reconnect and Host replacement. Check original submissions, project scope, effects, focus and non-replay.
- [ ] Run strict OpenSpec and applicable quality, formal, end-to-end and mutation gates. Record current-head CI, independent review, resolved threads and merge evidence per implementation PR.
- [ ] On qualified signed builds compare the three matched paths with opt-in real-model trials on non-sensitive projects. Report exact versions, budgets, completion, switches, routing errors and interruptions separately from offline results.
- [ ] Sync only merged and verified behavior to the owning canonical specs. Check incoming references and archive only after implementation, verification and sync.
