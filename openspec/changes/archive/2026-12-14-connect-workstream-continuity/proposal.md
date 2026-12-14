## Why

Users need to find the same job after its window closes, its Process exits or its delivery stalls.

## What Changes

Bind New, child creation, focus, resume, fork and recovery to typed owner operations. Carry evidence through delivery and waits.

## Closure boundary

Deliver one project-scoped path from New through Keep, focus, Resume and Fork.
Reuse the existing Root, routefs, lease, Ledger and owner evidence. Test Cron
contention without redesigning the scheduler. A missed acknowledgement or
unknown external result requires an owner read or manual resolution. Exclude
generalized transactions, automatic compensation and model polling.

## Capabilities

### Modified Capabilities

- `child-run-lifecycle` extends dispatch and recovery
- `agent-runtime-ui-file-surfaces` connects searchable history to the owner
- `delegated-result-handoff` tracks durable delivery criteria

## Impact

Phase 2 of [ADR-0068](../../../../docs/adr/0068-personal-computing-and-composable-intelligence.md). Extends the Ledger and runtime services used by CLI, TUI and desktop. Depends on the target and receipt contracts in the GUI changes.
