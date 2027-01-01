# Query the Memory Store visible to the caller

## Why

[Issue #1832](https://github.com/thinksmart-systems/alan/issues/1832) tracks memory recall in #1824.
The Host projects durable documents without the query file that RPC expects. The Memory tile
then ranks downloaded files, even after a successful empty query. A test-only mount masks the gap.

## What changes

- Serve read-only recall alongside mounted documents and keep each Process within its selected Store.
- **Breaking** RPC reports the actual Process query path under `/memory`. The operator retains
  `/mnt/mem` for browsing and querying visible domains. Remove client-side ranking.

## Capabilities

### Modified capabilities

- `runtime-memory-surfaces` owns scope, search results and child delegation.
- `external-control-plane` binds RPC recall to the attached target.

## Impact

Host assembly, CLI, RPC and Alan.app share the Store's search semantics. Keep `alan-memfs`,
checkpoint history and proposal commits. Pre-turn selection remains with `add-system1-memory-routing`.
