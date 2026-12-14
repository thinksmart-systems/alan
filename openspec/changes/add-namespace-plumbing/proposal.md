> **Deferred.** Revisit plumbing rules and handler routing only after three real Phase 8 Live Apps run and share a concrete need. Consolidating the existing Namespace browser requires no router. See the [delivery map](../../../docs/adr/0068-personal-computing-and-composable-intelligence.md#delivery-map).

## Why

A Client listing, a Process mount table and the Host grant inventory answer different questions. Confusing them produces both misleading file views and unsafe open actions.

## What Changes

Make each perspective inspectable on demand. Resolve resource descriptors through scoped handlers usable by desktop, tools and Agents.

## Capabilities

### Modified Capabilities

- `agent-runtime-ui-file-surfaces` defines scope-aware inspection
- `alan-app-service-integration` defines shared resource handling

## Impact

Phase 4 of [ADR-0068](../../../docs/adr/0068-personal-computing-and-composable-intelligence.md). Uses existing aP attachment, Host Mount Service, work discovery and app services. Adds no kernel registry.
