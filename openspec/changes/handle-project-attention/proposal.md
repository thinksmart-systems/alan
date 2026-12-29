## Why

Project Monitor counts outstanding work. A request can change between display and review, the latest action may be unrelated to an uncertain submission, and clearing the entire Inbox loses other unread reports.

## What Changes

- Review the exact displayed request using the existing decision flow.
- Open the relevant AgentFS source for each kind of uncertainty and preserve the Monitor return path.
- Mark one displayed workflow report read using its project and run identity, then reload the authoritative list.
- Run one-shot ephemeral workflows independently so they can produce reports while the canonical Host is serving the desktop. Stateful cron stream arguments are unchanged.

## Impact

Uses the existing desktop, AgentFS observation and project Inbox CLI. No new daemon, model calls, durable state or automatic retries.
