## Why

Alan can distinguish delegated input from desktop input, but the generic label hides which client sent each message. Earlier messages without a source also blend into Alan's replies.

## What Changes

- Keep all input bubbles on the right and move the source outside them.
- Use a small monochrome client mark and name when a recognized MCP client reports its name.
- Retain the external or neutral label when attribution is incomplete.

## Capabilities

### Modified Capabilities

- `external-control-plane` preserves optional per-input client metadata through submission and restoration.
- `file-tree-native-alan-gui` displays the committed attribution above each input.

## Impact

The MCP adapter, Host capability advertisement, Agent input and tape records, and desktop chat change together. The Host continues to control the delegated source. No new dependencies, external icon requests, or changes to authorization, routing or model context.
