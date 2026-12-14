> **Parked.** Do not start System 1 routing evaluation, corpus construction or held-out threshold work. Existing explicit commands and model calls remain unchanged. See the [delivery map](../../../docs/adr/0068-personal-computing-and-composable-intelligence.md#delivery-map).

## Why

An app selecting a resource and a Machine choosing a work target can need similar judgment. Each must retain deterministic controls and a predictable cost boundary.

## What Changes

Compose typed evaluation, deeper planning and event waits through scoped Connections. Keep explicit input and effect governance independent.

## Capabilities

### Modified Capabilities

- `llm-file-server` extends capability composition and provenance
- `agent-namespace-runtime` governs optional advice inside existing transitions

## Impact

Phase 5 of [ADR-0068](../../../docs/adr/0068-personal-computing-and-composable-intelligence.md). The proposed work extends ADR-0055 and does not gate service, isolation or Live App delivery. It leaves qualify-agent-input-routing parked and does not expand autonomous approval.
