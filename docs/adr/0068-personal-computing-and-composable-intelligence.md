# Personal computing and composable intelligence

Accepted direction, 2026-12-13. This decision amends ADRs 0055, 0062, 0064 and
0067. Delivery is tracked in OpenSpec. Existing canonical contracts remain
in force until their respective changes are implemented and synchronized.

## Problem

The desktop can attach to several boots with the same PID. A named Workstream
can outlive many such Processes. Selecting a project by directory, counting
only its focused Agent or taking a completed turn as delivery loses information
at exactly the point where the user needs to trust the system.

## Decisions

1. **One personal environment, bounded execution.** Start in Personal or
   restore the last environment. Personal can hold explicitly shared preferences,
   tools and knowledge. It has no implicit project mounts, summaries or credentials.
   Retain separate project Hosts for independent grants, failure and lifetime.
   Each boot has its own ordinary Root. Users can ask Alan to coordinate work
   without choosing a Root or granting a supervisor machine-wide access.
2. **Views are disposable.** The desktop owns placement and attention. New
   creates an unbound view. The first explicit operation can resolve a file,
   open existing work or require execution. A view can follow a Process, but
   opening a second view never duplicates execution. Keep direct Agent creation
   available for deliberate independent work. Separate Host creation is advanced.
3. **Work can outlive execution.** Use the Ledger for named work, the live
   Process reference for execution and the authorized rollout/checkpoint for
   continuity. Let Root dispatch, resume or promote work. Store results with
   their domain owners. A receipt needs evidence for the actual target and
   completion criteria. Neither text in Tape nor a window reference is a recovery
   image. Preserve explicit effect identity across waits, retries and recovery.
4. **Compose through files.** Follow Plan 9's per-Process namespaces and
   [plumbing](https://9p.io/sys/doc/plumb.html) for resource handling. Discover
   handlers in scope, respect explicit choices and open resources through the
   owner's interface. Within one boot, Root coordinates Workstreams via routefs.
   Between boots, pass only authorized task material and evidence to independent
   owners. A reference carries no grant. Keep host-native grants and credentials
   behind Host adapters.
5. **Intelligence is callable.** Prefer deterministic resolution of explicit
   actions. Offer bounded typed evaluation (System 1) for relevant choices and
   deeper planning and generation (System 2) when warranted. These modes compose
   inside a Machine or an authorized application. Neither requires a new Process
   or a model call on every input. Keep effects in existing policy and service
   owners. Preserve explicit Shell input and the parked automatic command
   classifier. Any new work-routing evaluator needs independent qualification.
6. **Apps compose capabilities.** A view may consume another service, a
   FileServer may stand alone and a command or Skill may be useful without a
   view. Preserve a single authority for each domain. Installation, activation,
   execution and authorization stay separate.

## Consequences

A global chat history would mix unrelated authority and context. A permanent
coordinator would survive Quit and hide costs. Instead, tools can operate
directly over the visible trees even when evaluation is unavailable. Explicit
delegation may continue while the app runs with no visible windows. Quit ends
its managed work after confirmation and graceful shutdown. No detached worker
survives on the user's behalf. Independent terminal owners retain their Hosts.

## Delivery map

Use these phase numbers in place of earlier local desktop numbering. Deliver
each slice through its owners and clients with positive, denied, stale and
recovery cases. Keep the existing personal daily-use qualification gates.

| Phase | OpenSpec owner | Observable exit condition |
|---|---|---|
| 0 | Architecture alignment | Decision conflicts resolved and obligations assigned |
| 1 | [`add-file-tree-native-alan-gui`](../../openspec/changes/add-file-tree-native-alan-gui/proposal.md), [`refine-alan-gui-workbench-ux`](../../openspec/changes/refine-alan-gui-workbench-ux/proposal.md), [`polish-alan-gui-pro-workbench`](../../openspec/changes/polish-alan-gui-pro-workbench/proposal.md), [`integrate-alan-gui-nsh-ui-sdk`](../../openspec/changes/integrate-alan-gui-nsh-ui-sdk/proposal.md) | Correct targets, truthful evidence and safe exit across boots |
| 2 | [`connect-workstream-continuity`](../../openspec/changes/connect-workstream-continuity/proposal.md) | Follow one job from New through delivery, wait, recovery or fork |
| 3 | [`add-personal-environment`](../../openspec/changes/add-personal-environment/proposal.md) | Return to work across domains without copying grants |
| 4 | [`add-namespace-plumbing`](../../openspec/changes/add-namespace-plumbing/proposal.md) | Open the same scoped resource from multiple clients |
| 5 | [`compose-intelligence-capabilities`](../../openspec/changes/compose-intelligence-capabilities/proposal.md) | Bounded advice with deterministic fallback and auditable cost |
| 6 | [`add-mcp2fs-and-metrics-fileserver`](../../openspec/changes/add-mcp2fs-and-metrics-fileserver/proposal.md) | Discover only visible tools and correlate effects and usage |
| 7 | [`add-container-execution-arena`](../../openspec/changes/add-container-execution-arena/proposal.md) | Demonstrate actual isolation or refuse launch |
| 8 | [`add-nsh-live-apps-runtime`](../../openspec/changes/add-nsh-live-apps-runtime/proposal.md) | Verify, run, inspect and promote a scoped app |

The continuous tiled desktop already precedes the guest runtime. Phase 8 owns
its window contract. Earlier phases build on that baseline. Fusion and guest
execution have separate acceptance gates. These phases neither activate parked
work nor establish a new milestone order for unrelated qualification projects.
