# Verify MCP turn evidence

## Why

The Step 0 probe and signed Beta 205 return two queued answers together on the first default wait. A failed shell command can look successful when its turn completes. An orchestrator needs to know which result it received before deciding what to do next.

## What Changes

- Keep the seven tools. Report one submission boundary at a time, retaining partial evidence across wait timeouts.
- Surface command exit, preview and presentation limits and the existing Action path. Advertise the target namespace within the Client view.
- Exercise ADR-0068 readiness Step 2 with disposable grants, real local commands and deterministic queued answers.

## Impact

- Affected specs: external-control-plane.
- Affected code: Agent Engine Action metadata, embed events, CLI MCP, ns and the existing probe. No new authority or client registration.
