## Why

A user who asks Alan to change course while it works should be able to
send that instruction from any client. Today the same action can wait
until the work finishes. Controls implying that the user first needs
to acquire ownership make it easy to revoke an external client's access
or pause work accidentally.

## What Changes

- Use the selected Alan Agent's turn activity for default interactive Send.
  Keep an explicit way to queue and retain independent Stop and decisions.
- Remove ownership switches from ordinary Agent views. Keep client access
  management separate and retain the existing revision checks.
- Treat external agents as clients acting on the user's behalf. Their own
  activity reports convey no reverse channel to their execution loops.

## Impact

Terminal, desktop and iOS use the same scheduling policy in the Agent
protocol crate. Existing aP records, automation modes, security controls,
and browser and desktop safety stops keep their contracts. See ADR-0071.
