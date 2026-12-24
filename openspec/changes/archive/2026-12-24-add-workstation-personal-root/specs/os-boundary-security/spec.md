## ADDED Requirements

### Requirement: Coarse-grained context taint gates external side-effecting egress
Agent Machine SHALL persist a `context_tainted` flag per continuity context.
Ingesting untrusted external content (web pages, GitHub/GDrive text, third-party
MCP responses, or tainted Subagent outputs) SHALL set `context_tainted` to true
for that context lifecycle. While tainted, internal workstation work SHALL run
freely, while external side-effecting egress and `/mnt/term` mutations SHALL
require single-action human Yield approval without clearing taint.

#### Scenario: Untrusted subagent summary taints Personal Root and gates external egress
- **WHEN** a Sandboxed Workstream fetches an untrusted external issue or web page and returns a summary to `Personal` Root, and `Personal` Root then attempts to send an external message or publish a remote comment
- **THEN** `Personal` Root's context is marked `context_tainted=true` upon ingesting the tainted output
- **AND** the external egress action pauses with a human Yield naming the taint provenance rather than auto-executing

#### Scenario: Tainted context keeps internal workstation work frictionless
- **WHEN** `Personal` Root has `context_tainted=true` and reads `/mnt/workstation`, writes Personal notes, or dispatches a Sandboxed Workstream to run local offline checks
- **THEN** those internal workstation actions proceed without extra taint prompts

#### Scenario: Single-action approval does not clear taint for later egress
- **WHEN** the user approves one gated external action inside a tainted context and the Agent later proposes a second external publish in the same context
- **THEN** `context_tainted` remains true and the second external publish also pauses for human confirmation until a fresh clean context or explicit taint reset occurs
