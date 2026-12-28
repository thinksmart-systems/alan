## Why

Alan already requires a real foreground development task before claiming
supervised self-development. One working patch leaves two gaps. Can a user
turn a result into a personal program? Can the resulting Alan build its own
successor and recover if the change breaks the development tools?

## What Changes

- Track the [North Star](../../../docs/adr/0077-self-hosting-personal-computing.md)
  through [six observable milestones](roadmap.md).
- Propose evidence for a self-hosting claim beyond supervised development.
  Use a bounded [Monitor experiment and candidate rehearsal](design.md).

## Capabilities

### Modified Capabilities

- `alan-interaction-model` gains qualification criteria for self-hosting.

## Impact

Planning only. No runtime, store, API, release or qualification status changes.
Each implementation needs a scoped change in the owning capability. No existing
change is superseded, resumed or authorized by this proposal.
