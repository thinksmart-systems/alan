# Interactive Send verification

Operated runtime: macOS 27.3 arm64, Rust 1.101.0. One bounded Alan task
on the installed Host edited the shared Send decision. The following
behavior checks used test-owned processes and local scripted responses.

- In a fresh Host, create a scoped MCP target and authorize its client.
  Attach the compiled terminal to that target in a PTY. Hold the first
  provider response to an MCP task, then send one message with Enter and
  another with Tab. Release a read-only tool call once both inputs arrive.
  The provider observed the original task, then the task and guidance
  together, then all three inputs in the next turn. Each input appeared
  once. The queue drained without pausing. The client could still publish
  progress after completion. Detaching left the access revision unchanged.
- Terminal PTY and renderer tests cover completion and request precedence,
  ordered commands and a rejected late submission.
- Desktop NSH input events cover Return, the primary button, Queue, command
  submission and revoking client writes while a decision is pending.
- iOS tests decode Quick Capture and detail writes. They cover late input,
  stale drafts, distinct hosts and a Settings action through AgentFS.
