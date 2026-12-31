# Inspect · Monitor ordering

[PR #1656](https://github.com/thinksmart-systems/alan/pull/1656) delivered
the [two-row experiment](../2026-12-31-qualify-alan-self-hosting/design.md#one-result-two-rows).
Codex reviewed `8b3cf73c182170f637f70e76575a423750ca20fb` with no findings
or unresolved threads. The squash commit
[`b1e8ef469`](https://github.com/thinksmart-systems/alan/commit/b1e8ef4695a58720544aef2cca7cc5924ebb4cb5)
has the same tree.

## What a person can check

In Agents Monitor, choose **Why?** on the later row and **Pick** on the
earlier one. Read the snapshot in display order. It identifies the first
difference or stable tie, built-in revision, Rust source and available build
metadata. Pending counts cannot establish an external operation's outcome.
Choose **Done** or press Escape to dismiss the comparison.

## Evidence and limits

- The [comparator](../../../../apps/alan-gui/src/desktop/agents_monitor.rs)
  drives both sorting and the explanation. The [native tests](../../../../apps/alan-gui/src/desktop/product_gate.rs)
  check reverse selection, Alpha becoming idle behind Beta, changed labels,
  equal paths on different boots, replacement and disappearance. Captured
  inputs survive while the list changes. Draft and focus survive, the intent
  channel stays empty and pending requests stay outside review.
- On macOS arm64, `just verify-fast origin/main` passed GUI Clippy and 464
  tests. Three isolated tests ran through `just product-gate`. OpenSpec,
  five existing Quint models and repository quality passed. Quint did not
  model this GUI behavior.
- The clean local head and the [CI trial merge](https://github.com/thinksmart-systems/alan/actions/runs/52340588207/attempts/4)
  (`b7a6dd2587681c294a5c22f4d89fdb99f61bfde4`) both passed all eight
  product stages. The first three CI attempts lacked a macOS runner for
  this job. The [scoped fixture](../../../../apps/alan-gui/src/desktop/namespace/tests.rs)
  drives native NSH controls with Root and project Agent snapshots from an
  isolated Host. A separate GUI process exercises Monitor counts and control
  handback. The provider is scripted. These checks cover neither pixel layout
  nor paid inference, production data or real-device interaction.
- Inspection changes no rules. Modify still needs the responsible service
  to supply authoritative outcome coverage. Daily-use qualification and
  self-hosting remain open.
