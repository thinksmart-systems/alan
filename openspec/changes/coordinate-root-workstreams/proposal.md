# Coordinate Workstreams through the Root Agent (P3)

## Why

A user should be able to delegate two goals, discuss a third topic, and return only for decisions that require them. A flat list of workers makes the user prioritize implementation details. Forwarding every worker transcript to Root has the same problem at a different scale.

## What changes

1. Give Root a bounded view of its authorized work. Show important changes and gaps first. Keep the catalog and original receipts available for inspection.
2. Let a named Workstream's existing Agent coordinate bounded verification on demand. Ordinary work needs no extra Agent. Retain one extra level only.
3. Keep planning, verification, resumption and factual handoff with the Workstream. A worker's reply cannot establish delivery.
4. React to changes without a continuous inference loop. Aggregate normal progress quietly and escalate an unresolved decision at its owner.
5. Let the user answer from the Root conversation and keep Monitor available for inspection and direct takeover.
6. Start independent project work from the same conversation after the user reviews a specific binding, access and goal.
7. Keep read-only clients discoverable without soliciting a decision. Preserve the chosen layout when the live Agent count changes or the desktop reopens.

## Impact

The existing Agent Runtime, Project Ledger, AgentFS and native client remain the owners. Changes affect child-run lifecycle and native GUI contracts. See [design](design.md) and [acceptance](tasks.md). No ambient project sharing, permanent coordinator service, paid background inference, automatic grants or recursive worker pool.
