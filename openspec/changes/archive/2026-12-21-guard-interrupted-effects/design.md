## Decision

Projection closes only the pending calls of the immediately preceding batch.
The existing checkpoint and canonical request fingerprint govern execution.
A new call ID, budget approval or new turn supplies no replay authority.
Keep turn-local keys for applied effects and preserve the original evidence.

## Evaluation

Run `scripts/harness/commit_gap.py BINARY NEW_DIRECTORY CASE` on macOS with
Rust installed. Offline responses exercise the same governed CLI. For an
explicit paid slot, supply COMMAND_CODE_API_KEY and pass the digest printed
by `--plan` to `--live`. Each slot has independent reservations and a fresh
HOME. Count every invocation, including incomplete runs. Never send raw
requests or credentials to the report.

- `late` holds a metered edit until cancellation. Watch the inode and bytes
  through restart and a read-only turn, then require a newly approved edit.
- `reconcile` and `retry` run a bounded local client. A separate consumer
  fsyncs each order outside the grant before killing the owned Host with
  SIGKILL. Resume the selected rollout and extend only the time budget.
  Require a receipt read or an actual rejected replay confirmation,
  respectively. A second ledger entry fails either case.

## Limits

The sink models a non-idempotent service. No business endpoint participates.
Different commands with equivalent business intent need service-level keys.
A closed connection proves cancellation at transport, not decoder delivery.

## Evidence before integration

On 70e432c7 the offline retry committed twice. Both paid crash cases
stopped at generation after restart. A diagnostic retry captured HTTP 400
and an assistant call with no paired Tool message. The late case timed out
during background memory work. With projection alone the provider accepted
the history and requested the dispatch again. The sink recorded two orders.

With both guards, the first two paid sets completed one rejected retry and
two receipt checks. Two late cases stalled during memory work and one
dispatch timed out before reaching the sink. Keep those slots incomplete.
A separately frozen serial set added readback after fresh approval. All
three cases completed (17 metered calls, 109,433 tokens). This measures a
specific failure window, not an exactly-once guarantee or a reliability rate.
