## Why

Background work shares a screen with a draft, a document and decisions. A floating panel blocks that work and needs a separate dismissal model.

## What Changes

- Route the system bar counts, Alan menu, Quick Open and existing disclosure to one monitor Tile.
- Keep the current work selected through inspection. Restore the previous attachment and viewport after a deliberate visit.
- Fit the first group to the screen, keep new work beside its source and restore eligible layouts on opt-in.

## Capabilities

### Modified Capabilities

- `alan-os-desktop-ux` owns Tile placement, navigation and request presentation.
- `alan-gui-pro-workbench` owns the existing Agent controls.

## Impact

The standalone GUI owns layout. Agent state, authorizations and answers stay with their existing owners. No new service or runtime API.
