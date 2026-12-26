## Why

A temporary chat can acquire two views during startup. The desktop conflates
queue operations with user pauses, and tool summaries cross input boundaries.
The installer already counts downloaded bytes but its companion gets only the
terminal report. Verifying directory access currently returns an entire listing.

## What Changes

- Bind a launch to the intended Agent once. Keep pending input after live output.
- Show scoped actions in Chat and separate action receipts in Tape.
- Stream opt-in installer progress to the desktop without changing normal JSON output.
- Allow a directory readability check without emitting entry names. Preserve
  the source of each mounted rule and avoid repeated identical content.

## Impact

Affects the desktop, update command, Agent prompt and directory Tool. Existing
listing behavior, grants, rollback indexes, installation authority and persisted
formats remain unchanged.
