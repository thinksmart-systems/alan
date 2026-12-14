> **Deferred.** Only a lightweight default startup preference may be taken up on demand. Cross-boot descriptor exchange, federated namespaces and the wider Personal rollout remain out of scope. See the [delivery map](../../../docs/adr/0068-personal-computing-and-composable-intelligence.md#delivery-map).

## Why

Returning to familiar work should not depend on choosing a Root or exposing every project to a single Process.

## What Changes

Offer a Personal starting point, a scoped launcher and ambient attention across independently owned Hosts.

## Capabilities

### New Capabilities

- `personal-environment` defines cross-environment navigation and attention

### Modified Capabilities

- `message-routing` defines handoff between separate boots

## Impact

Phase 3 of [ADR-0068](../../../docs/adr/0068-personal-computing-and-composable-intelligence.md). Builds on work discovery and the managed Quit contract. Affects System Store preferences, Host adapters and shell projections.
