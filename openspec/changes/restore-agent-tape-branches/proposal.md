## Why

A Process-local Tape view and an entire recorder revision cannot identify
the exact context a user selected. Today's Workstream fork quotes a result.
Using it to explore an earlier decision loses history.

## What Changes

- Define recovery from a single ordered source for Machine and action views.
- Add independently verifiable closed Agent Tape boundaries and shared
  immutable prefixes. Keep existing continuation and result quoting intact.
- Introduce explicit branch selection and separate historical facts from
  execution authority. Qualify storage and recovery before expanding clients.

## Impact

Agent engine, private recorder storage, Workstream service, protocol, desktop
and ADR-0078. Additive opt-in eligibility. No rewrite of existing histories.
