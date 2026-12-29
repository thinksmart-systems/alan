## Why
Chat and the Tape tab expose separate lists. Locating the input behind an action requires remembering a number, and a bounded preview can hide the beginning of a long task entirely.

## What Changes
- Use existing input, frame and receipt identities for navigation and inspection.
- Preserve per-Agent reading state. Keep review separate from submission and rollback.
- Add read-only adjacent records, comparison and explicit draft references, followed by range browsing and durable continuity.

## Impact
The optional desktop uses existing Process files. No provider calls, new persistence service, change of authority or new recovery verb.
