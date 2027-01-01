# Run a development trial

Use the trusted checkout on macOS with Node 24 or newer. Keep the
controller, its inputs, binaries, receipt directory and evidence outside
the author's grant. Use only independently reviewed builds. Separate
homes isolate state but cannot confine malicious native code.

1. Record the digest of the executable that actually ran the author.
   Give it a disposable source tree. Require the author to run tests,
   build and submit a request file with `source` (full Git commit),
   `candidate` (SHA-256 of its executable) and a fresh `nonce` (32 random
   bytes as lowercase hex). End the author session and revoke its grant.
2. Review the diff, rebuild separately, run independent checks and compare
   the two artifacts' behavior. Freeze the exact executable chosen for
   trial in a private directory. Copy only regular files. A new build
   may behave identically and have a different hash.
3. In a private reviewer-owned directory create a review JSON file with
   the same three fields, `author`, `diff` and `checks` (SHA-256 of the
   running author, reviewed patch and independent check report) and
   `outcome` set to `passed` only after acceptance. Supply its independently
   approved SHA-256 separately. These are owner attestations. The launcher
   cannot establish review, build provenance or test quality from hashes.
4. Run the following commands from the trusted checkout. Keep the review
   directory and its exclusive nonce receipt across retries. A consumed
   request needs a fresh decision even if startup fails.

```sh
node scripts/harness/development_trial.mjs REVIEW APPROVED_SHA256 REQUEST AUTHOR_CLI CANDIDATE_CLI
node --test scripts/harness/test_development_{trial,report}.mjs
```

The trial creates a disposable read-only grant on the predecessor and
rechecks its revision across launch and recovery. The candidate boots
with separate state and no project access. The controller interrupts a shadow launch, verifies the predecessor remains
alive, starts the trial again, drains the
predecessor, interrupts the candidate and boots the predecessor on its
own original store. Test revocation before declaring recovery. No daily
Host is restarted. The controller confers no installation authority.

After the second transition, also run
`node scripts/harness/replay_generations.mjs A SHA_A B SHA_B C SHA_C`
for work continuity, interruption and revocation across the three CLIs.
Keep the [remaining handover checks](../archive/2026-12-31-qualify-alan-self-hosting/design.md#candidate-handover)
separate, including incompatible data and unresolved effects.

For each live Observer ledger, run
`node scripts/harness/development_report.mjs EVENTS.jsonl ...`.
Record the output alongside the first result, retries, tool checks, time
to useful output, interventions and assistance. Elapsed time ends at the
last event. Totals use the relay's estimated prices. A missing settlement
leaves cost unknown. Exclude simulated calls and avoid summing parallel
elapsed times as wall time.
