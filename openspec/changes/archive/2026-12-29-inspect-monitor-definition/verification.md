# Inspect 1.5 · From a Monitor decision to a draft

This extends [the first comparison](../2026-12-29-inspect-monitor-order/verification.md)
under [ADR-0077](../../../../docs/adr/0077-self-hosting-personal-computing.md).
It closes the read-only inspection step for Monitor ordering. Modify, personal
bindings, replay and outcome-aware ranking remain open.

## Try it

Choose **Why?** and **Pick** in Agents Monitor. **Definition** shows the
[ranking and comparator](../../../../apps/alan-gui/src/desktop/agents_monitor/ordering.rs)
built into this GUI, a digest of that module, source path, available build
metadata and the rebuild boundary. This digest identifies just the ordering
source. **State** shows which [condition](../../../../apps/alan-gui/src/desktop/agents_monitor/evidence.rs)
matched each row. Read request coverage, first observed request ID, activity,
control, queue evidence and observation freshness as of capture. A pending
count cannot establish whether a remote operation succeeded.

Use **Ask Alan** to preview the selected rows and built-in source for the
focused live Agent. Check the boot and Agent before **Attach to draft**.
This can share labels and identifiers between workspaces. The composer keeps
the user's text. Remove the chip to discard the reference. Only sending
shares it with the Agent and its model. No tool, mount, permission or live
object resolver accompanies the copy.

## Handback and first admission

A delegated write can finish before the engine consumes pause and input.
In a fresh queue, the first read can legally return the canonical unknown
revision zero. The first durable admission supplies the evidence. In an
isolated Host probe 14 of 16 immediate MCP reads were unknown. All 16 reached
the correct paused receipt. Repeating with the new guard gave 15 initial
unknowns and 16 correct receipts. The old CI assertion did not log its first
snapshot, so those historical values cannot be reconstructed.

- [Harness #1659](https://github.com/thinksmart-systems/alan/pull/1659)
  waits only through the canonical unknown in this fresh fixture. The first
  known observation must be paused with exactly the submitted ID pending and
  no active or uncertain IDs. Contradictory observations fail immediately.
- [Engine regression #1663](https://github.com/thinksmart-systems/alan/pull/1663)
  exercises the real actor views, input stream, recorder and publication in
  a fixed schedule without sleeps. The held input dispatches once after
  explicit continue. Existing turns may finish. Handback does not resume
  the queue. No runtime semantics changed.

## Acceptance evidence

| Change | Reviewed head | Squash on main | Product report revision |
| --- | --- | --- | --- |
| #1659 | `8cdc3c9c9` | `a0ad40be3` | [5653b968a](https://github.com/thinksmart-systems/alan/actions/runs/52415231715/attempts/2) |
| #1663 | `88641a135` | `80148aeab` | [d40073d62](https://github.com/thinksmart-systems/alan/actions/runs/52418158730) |
| [#1662](https://github.com/thinksmart-systems/alan/pull/1662) | `a539e9ba2` | `5e4855c39` | [69f79cf5c](https://github.com/thinksmart-systems/alan/actions/runs/52417803541) |

- Each listed head passed applicable CI and independent Codex review with
  no unresolved threads. The first macOS jobs on #1659 were cancelled before
  assignment for runner capacity. Its retry completed on the same head.
- On macOS arm64, affected Clippy and 3,688 engine/dependent tests passed
  (16 skipped). The initial dual-Host bootstrap hit a package-store timeout
  under load. The unchanged suite passed with three test workers. GUI Clippy
  and 468 tests passed (three gated tests excluded). OpenSpec, dependency
  checks, all five existing Quint models and repository quality passed.
  These models do not prove the GUI or the scheduling regression.
- [Native controls](../../../../apps/alan-gui/src/desktop/product_gate.rs)
  check the exact embedded source, state explanations, draft preservation,
  removal, destination drift and frozen inputs through the submit intent.
  The scoped launch stage exercises inspection with real Host snapshots.
  A test harness fix captures the press target before reading rendered text
  consumes the incremental UI update.
- All three CI product reports and a clean, local combined build of those
  three heads on `a01c20bee` passed all eight stages of `just product-gate`.
  The combined run verified fresh native supervision and scoped recovery with
  zero additional resume turns. Access, denial and source cases used the
  scripted loopback provider. This does not measure a live model's judgment
  or qualify autonomous development.
