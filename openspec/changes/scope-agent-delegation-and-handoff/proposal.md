# Scope Agent delegation and handoff

## Why

A user needs to guide a running Process, stop future automated writes and
review waiting work without cancelling the active turn or losing its evidence.

## What Changes

- Bind automation writes to a live attachment and one boot and PID (ADR-0071).
- Pause ordinary dispatch on takeover. Keep interrupt, continue and discard separate.
- Surface the same controls and queue in Alan Dev. Discover live work without
  publishing task contents and route decisions back to the originating request.

## Impact

AgentFS actor views, Agent Machine queue, local Host attachments, CLI, MCP and
Alan Dev. No new controller, queue, persistence or wire identity. Client setup
and Live Apps remain outside this change.
