# ADR-0075 · App-owned replication over ordinary files

Status: Accepted direction, 2026-12-26. [OpenSpec proposal](../../openspec/changes/define-app-replication-boundary/proposal.md) pending implementation evidence.

## Problem

A reader closes a laptop before opening a second device. A live mount can
reach the laptop while it is awake. It cannot give the second device a
durable copy after the laptop sleeps. Replaying writes on reconnect could
also repeat a command or approve a pending request.

## Decision

Keep three operations independent.

| Operation | Owner | Lifetime |
| --- | --- | --- |
| Access an exported tree | Process namespace and authenticated aP attachment | Bounded by the mount, peer and lease |
| Save and reconcile domain data | Application on each device | App-defined durable local state |
| Act on a resource | Owning service under current grants | One authorized operation |

An application may use local storage and exchange its own data without
booting Alan. When connected, its FileServer projects that same local
state. A Tool or Agent sees only the mounted view. The application chooses
its identifiers, persistence, retention and merge rules. Alan has no
second copy of the application's database.

If an app exposes exchange files, an ordinary user-space Process can
copy between explicitly granted endpoints. An app can also exchange data
directly with its own storage provider. A durable intermediary can bridge
disjoint online windows. A live Iroh connection or relay alone cannot.
Transport of an opaque record conveys neither resource access nor intent
to execute. A copied task description still needs an authorized executor.

## Consequences

Keep aP byte-oriented. Preserve process-local mounts, directional exports
and revocation. No Kernel changes, global sync tree, automatic background
process, shared SQL schema or mandatory CRDT engine. A filesystem mirror
would mix data with live controls. A universal merge policy would discard
domain intent such as choosing an earlier passage.

Slowpage owns the first use case in its ADR-0001. It can ship independently.
Before extracting a shared copier or file convention, identify two existing
production callers with the same contract. A proposed Memory Store integration
does not count. This decision adds no delivery phase or dependency to the
[ADR-0068 delivery map](0068-personal-computing-and-composable-intelligence.md#delivery-map).

## Related decisions

- [ADR-0028 · directional remote mounts](0028-remote-attachment-model.md)
- [ADR-0069 · app FileServers and thin clients](0069-app-fileserver-and-thin-ap-client.md)
- [ADR-0072 · live attachments](0072-single-instance-host-and-alan-anywhere.md)
