# Revocable Agent delegation and human control

Accepted direction. Refines [actor views](0063-actor-fileserver-multi-writer-and-event-supervision.md)
and [external control](0066-file-native-external-control-plane.md). Implemented
for local Process attachments. See [Step 3 verification](../../openspec/changes/archive/2026-12-21-scope-agent-delegation-and-handoff/verification.md)
for the native checks and [ADR-0068](0068-personal-computing-and-composable-intelligence.md#product-readiness-order)
for separate client and daily-use qualification.

## Problem

A person reviewing a failing test wants to finish the running check, prevent
queued edits and guide the same Agent. A shared writable Client view cannot
revoke one delegate independently. Interrupt cancels the current turn.
Neither observation nor an interrupt transfers authority.

## Decision

- A user can address Alan directly or through an external client such as
  Codex or Antigravity. The external client acts on the user's behalf.
  Alan coordinates its own Agent Processes. Publishing progress from a
  client conveys no ability to steer work running inside that client.
- The workstation's Root Agent is the usual destination. A user can also
  address a selected Workstream's live Agent. A message stays with its
  destination even when another client changes focus. Never deliver it to
  both the Root and the worker.
- Interactive Send guides a running turn by default. Queue explicitly
  requests a later turn. Idle Send starts work. Commands, decisions and
  Stop keep their own semantics. A late or unconfirmed message must not
  become a second submission. Machine clients keep explicit mode selection.
- The user retains original authority. The Host may delegate bounded operation
  of one Process reference (boot and PID) to at most one live automation
  attachment at a time. Existing grants, posture and isolation still apply.
  Other authorized clients may observe. Never follow later GUI focus.
- Bind delegated access to the authorized connection and its descriptors.
  Recheck authority where effects commit, including buffered input and request
  responses on clunk. Revocation invalidates old writes even after reauthorization.
  Keep engine output leases and parent/child supervision independent.
- Reading, sending, answering and stopping leave the client's authorization
  unchanged. Keep access management separate from everyday interaction.
  The existing `takeover` operation revokes client writes and pauses pending
  ordinary inputs. Active work can finish. The owner decides whether to
  continue or discard the queue. Completed effects stand.
- Explicitly restoring access (`handback`) reauthorizes only the original
  verified connection within its current scope. It never resumes queued
  work or replays effects. A disconnected delegate needs a fresh grant.
  Closing a view leaves authorization and Host ownership unchanged.
  Owner exit still ends its instance.
- In-scope task questions can go to a delegate. Expanding grants, raising
  trust or answering a human-only request requires the owning authority.
  A same-UID check, display label, UI focus or confirmation token alone cannot
  prove human approval. Check ordinary attachment, Host commands and GUI
  automation for wider access. Refuse delegation that cannot be confined as
  requested. Do not claim isolation from arbitrary programs running with
  the user's full Host privileges.

## Consequences

Enforce access in existing Host and AgentFS paths. Keep scheduling with the
Agent Machine and facts in its queue, actions, requests and Tape. Expose the
same decision through CLI, MCP and GUI. No controller registry, lease renewal
service, second queue, aP identity field or persistent hand-back record.
Browser login, desktop emergency stops and companion revocation retain
their own safety rules.
