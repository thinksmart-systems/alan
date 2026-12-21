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

- The user retains original authority. The Host may delegate bounded operation
  of one Process reference (boot and PID) to at most one live automation
  attachment at a time. Existing grants, posture and isolation still apply.
  Other authorized clients may observe. Never follow later GUI focus.
- Bind delegated access to the authorized connection and its descriptors.
  Recheck authority where effects commit, including buffered input and request
  responses on clunk. Revocation invalidates old writes even after hand-back.
  Keep engine output leases and parent/child supervision independent.
- Opening a view, offering guidance, answering a question and interrupting a
  turn do not require taking over. Taking over revokes delegated mutation,
  allows active work to finish and pauses pending ordinary inputs. Show the
  existing queue for explicit continue or discard before dispatching more.
  Keep interrupt available. Completed effects stand.
- Hand-back explicitly grants access again to the verified original attachment,
  within its current scope. A note may point to existing evidence. Never submit
  a turn, resume queued work or replay effects implicitly. A disconnected
  delegate needs a fresh explicit grant. Closing a window does not hand back
  or change Host ownership. Owner exit still ends its instance.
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
