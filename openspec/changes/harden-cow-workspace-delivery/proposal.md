## Why

An isolated Agent Process may leave behind only a textual patch. A binary change cannot
be recovered from that patch, an evicted base blob can be confused with later Host
bytes, and a failed exit export can be followed by deletion. Separate forks may also
observe different inputs. A successful preflight cannot explain an interrupted
multi-file sync.

## What Changes

- Make the selected or handed-off file delta recoverable independently of clone lifetime.
- Pin one source for an executable arena and honor the physical parent of a nested fork.
- Guard explicit sync-back with an expected delta and record interrupted outcomes for
  read-only inspection. Preserve ordinary conflict refusal and explicit user selection.

## Impact

Host Mount Service owns physical files, immutable inputs and local recovery records.
BranchFS coordinates logical branch identity. Agent Runtime Service coordinates the
candidate lifetime through opaque handles. No new Kernel types, ambient authority,
external storage service, automatic Host writes or LayerFS dependency.
