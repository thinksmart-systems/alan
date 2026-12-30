## Why

Changing keyboard focus replaces an already live conversation with a short peer preview and can label an Agent switch as a Host connection. A user cannot rely on the contents of adjacent tiles during concurrent work.

## What Changes

- Share each Host attachment and keep an event and output subscription per open Agent identity, including offscreen tiles.
- Reopen the existing editor for a Host and Agent, including when Root resolves to a concrete process.
- Retain each tile's reading surface, draft and stream. Separate presentation from the single active input and control owner.
- Share the new conversation layout across draft and live empty tiles. Keep session-specific actions explicit.

## Capabilities

### Modified Capabilities

- `alan-os-desktop-ux` owns the lifecycle of an open Agent tile and treatment of keyboard focus.

## Impact

Alan GUI desktop, renderer and Host observer. No protocol change or expansion of control rights.
