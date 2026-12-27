## Why
Recovery creates a new rollout ID. Clients cannot tell which source was loaded.

## What Changes
Expose the immediate source ID in the scoped catalog after successful Root recovery.

## Impact
Startup identifies the replayed source. Agent Runtime Service checks both records
before publication. Commands, permissions and durable storage remain unchanged.
