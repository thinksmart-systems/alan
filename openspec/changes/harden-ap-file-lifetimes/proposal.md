## Why

A valid prefix can survive a failed write. Cleanup that clunks the fid can then publish a partial message, start a Process or replace a file. Even a complete document on a disconnected client lacks an explicit commit. A shared FileServer needs to know which handles each connection can release.

## What Changes

- Make failed document writes permanently uncommittable on that fid. Add `Discard(fid)` for release without publication.
- **BREAKING** Require compatible peers for buffered writes. Keep ordinary read traffic and transport setup compatible.
- Bound live resources, finish finite streams explicitly and avoid repeated work on paged reads.

## Capabilities

### Modified Capabilities

- `plan9-kernel-substrate` governs document state, fid ownership, stream completion and union directories.
- `ap-wire-transport` governs connection cleanup, compatibility and bounded transfers.

## Impact

Tracks #1827, #1834–#1836, #1845 and #1846 under #1824. FileServer implementations, actors, views and clients migrate together. Host directory metadata stays with #1830. Search and Memory Store semantics stay with #1831 and #1832. No new service, durable store or event channel.
