## Why

A permanent row of Agent commands duplicates the focused window and suggests a project diff exists even for a read-only conversation. A line selection, in contrast, can be useful in another window.

## What Changes

- Keep desktop commands in the Alan menu and keyboard shortcuts. Keep local views and window controls on their tile.
- Let the active Namespace selection add an editable reference to its originating chat. Do not submit a turn or introduce a new IPC method.
- Offer project changes from the completion receipt when the Host reports a diff.

## Impact

- Affected specs: file-tree-native-alan-gui
- Affected code: apps/alan-gui desktop, composer, transcript and handoff receipt.
