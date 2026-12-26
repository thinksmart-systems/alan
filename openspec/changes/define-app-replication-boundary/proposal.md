# Keep application replication separate from live access

## Why

A remote client can lose connectivity after a write. Treating a mount as
a replica would give callers false durability guarantees and could repeat
effects when the client reconnects.

## What Changes

Clarify the existing app integration contract for applications that keep
local replicas. Specify observable behavior at disconnect, delivery,
revocation and restart. See [ADR-0075](../../../docs/adr/0075-app-owned-replication.md).

## Capabilities

### Modified Capabilities

- `alan-app-service-integration` — [app ownership, transfer and authority](specs/alan-app-service-integration/spec.md).

## Impact

Design and conformance work only. Existing app mounts, peer mounts and
remote leases keep their contracts. No new CLI, service, storage dependency,
wire type or required exchange endpoint. The active peer mount and cloud
Workstation changes retain their scopes.
