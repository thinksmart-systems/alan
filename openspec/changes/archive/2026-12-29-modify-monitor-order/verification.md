# Modify · Local Monitor order

[ADR-0077](../../../../docs/adr/0077-self-hosting-personal-computing.md)
and the [roadmap](../2026-12-31-qualify-alan-self-hosting/roadmap.md) call for a
change that can be tried, checked and undone where the work is visible.

## What to try

Select **Why?** on a row. **Ask Alan** now accepts a single selection.
The preview includes position before filtering, the selected inputs and
compiled source. A single row gives no pairwise decision. Only **Attach to
draft** adds the reference. Only sending shares it with the chosen Agent.
The paper trail ends at that frozen copy.

To compare, **Pick** another row. **State** shows the captured operation IDs,
revision and statuses when available. **Try order** previews unknown Tool
effects first across all rows before filtering. Compare the positions with
the built-in order. Selecting **A first** or **B first** teaches an example.
The local [preference](../../../../apps/alan-gui/src/desktop/island/order/book.rs)
retains two flags in baseline order and the expected winner. The four flag
combinations bound the example set. **Save revision** does not activate it.
**Use here** needs compatible inputs, the saved choice and passing examples.
**Undo order** restores the prior choice even after reloading preferences.

The [Machine](../../../../crates/agent-engine/src/agent_machine/effects.rs)
owns only the latest tracked Tool effects in its deduplication index. An
unsettled live checkpoint cannot stand in for a recorded unknown outcome.
The [trial](../../../../apps/alan-gui/src/desktop/island/order/modify.rs)
requires a complete census, recent observations and coverage of every row.
Above 64 operations per Machine or 128 rows, or with missing evidence, the
Monitor retains built-in order. The preference affects no other consumer.

## Evidence

| Change | Reviewed head | Squash on main | Offline product run |
| --- | --- | --- | --- |
| [Machine and continuity #1666](https://github.com/thinksmart-systems/alan/pull/1666) | `9164b56b3` | `e5f059f40` | [5088a68ee](https://github.com/thinksmart-systems/alan/actions/runs/52442820699) |
| [Native Monitor #1669](https://github.com/thinksmart-systems/alan/pull/1669) | `e23075992` | `8f5870ca4` | [e6034f517](https://github.com/thinksmart-systems/alan/actions/runs/52454065338) |

Both reviews completed without findings or open threads. Each clean
product run used the same tree as its reviewed head. All eight stages
passed with a scripted loopback provider. The second run exercised
[the native Monitor](../../../../apps/alan-gui/src/desktop/product_gate.rs)
on a disposable Host with a fresh scoped Agent and root. Both retained
their positions with complete coverage. No real external effect was induced.

On macOS arm64, the first affected run failed three terminal assertions
under ASCII output. With Unicode terminal settings the same checks passed
along with the rest of the 5,152 affected Rust, 468 GUI and 117 iOS tests.
The UI change passed 471 GUI tests. Initial mounted tests needed a full
frame for unchanged NSH controls. An ambiguous three-row fixture selected
two equal flags and correctly blocked adoption. The final deterministic
pair places a recorded unknown ahead of a failed operation and preserves
the decision count, focus and draft. In one mounted run selection to first
trial frame took 45 ms and an edit to the next frame took 1.3 ms. These
are local component measurements, excluding human time and physical paint.

Tests reopened the saved file, rejected stale writers and incompatible
data, restored the prior binding and exercised missing census coverage.
No manual visual sign-off, physical scroll measurement, OS process relaunch,
live model, arbitrary rule language or global point-and-ask support is claimed.
See the [next experiment](../2026-12-31-qualify-alan-self-hosting/design.md#let-me-point-before-i-know-the-question).
