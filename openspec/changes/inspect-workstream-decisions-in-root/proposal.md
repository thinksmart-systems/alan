## Why

An operator picking a pending question in Monitor has to relocate it in Root
and switch away from Chat to trace its origin. Repeated titles and request
numbers across projects make it easy to inspect the wrong evidence.

## What Changes

- Collapse live teams in the default Monitor view while preserving Agent counts and filters.
- Carry the selected review to Root when ownership can be verified.
- Connect the decision card to the source Agent’s neighboring Tape Tile from `view-agent-tape-beside-chat`.

## Impact

Alan desktop presentation only. No new Host writes, protocol, session manager
or Workstream Tape. Existing in-place Tape navigation remains available for
Chat links, recovery and explicit rollback.
