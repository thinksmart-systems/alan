## Why

Desktop history passes a selected rollout to a launcher that ignores it.
The canonical Host currently opens a fresh scoped Process. Its history
catalog and immediate-source receipt describe the shared Root. Reusing those
receipts would conflate two different targets.

## What Changes

- Immediately prevent an unsupported continuation from opening fresh work.
- Make independent continuation an explicit, validated operation inside the
  canonical Host. Verify the direct source on the returned Process.
- Apply the same semantics to an explicitly chosen saved desktop slot.
  Continue to allow opening fresh work as a separate choice.

## Impact

Affects the local Host command plane, Agent Runtime Service, authorized
AgentFS history and desktop. Preserves shared Root switching and the
[canonical Host requirement](../../../specs/file-tree-native-alan-gui/spec.md#L44-L55).
On adoption this supersedes the per-slot Host launch and automatic execution
recovery assumptions in `add-alan-gui-session-restore`. That change retains
local layout, draft and preference ownership. Reconcile its pending delta and
task claims before either change is archived.
