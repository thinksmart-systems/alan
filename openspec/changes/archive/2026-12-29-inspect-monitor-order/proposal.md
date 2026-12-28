## Why

The Monitor orders work across boots. A person cannot see what decided
the order or whether missing external receipts were considered. This is
the first read-only experiment in [ADR-0077](../../../../docs/adr/0077-self-hosting-personal-computing.md).

## What Changes

Select two rows in the existing Monitor. Explain their observed order with
the same comparator that sorted the rows. Keep the comparison until dismissed
and disclose changes to the live inputs. No edits, approvals or inference.

## Capabilities

### Modified Capabilities

- `alan-os-desktop-ux` gains read-only inspection of Monitor ordering.

## Impact

The GUI owns the selection and comparison. Reuse the existing Monitor detail
lifetime and leave all Process state, filters and decision paths intact.
This does not start Modify, resume any paused phase or qualify daily use.
