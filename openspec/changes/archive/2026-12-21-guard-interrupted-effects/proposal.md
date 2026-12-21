## Why

A Host can die after a service commits and before the Tool returns. Recovery
then exposes an unanswered call to the provider. A new user turn can also
move the same request outside the original deduplication key.

## What Changes

- Close incomplete Tool batches with explicit uncertainty in model input.
- Require the existing replay confirmation across user turns for identical
  unresolved effects. Keep successful deduplication scoped to one turn.
- Probe late edits, receipt reconciliation and retries through the owned CLI.

## Impact

Agent Machine history projection and Tool execution. No new stored fields,
provider configuration, client registration, background retry or live CI.
