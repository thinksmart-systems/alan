## Context

[App integration](../../specs/alan-app-service-integration/spec.md) already
assigns durability to the service owner. [Remote access](../../specs/remote-access-service/spec.md)
defines what survives transport loss. Neither gives the Host permission to
scan an app's files or store a replica.

## Goals / Non-Goals

Make offline ownership and retry behavior testable using existing file
operations. Leave scheduling, device enrollment, exchange format, encryption
at rest and merge policy with the app and its chosen storage. Do not expose
a new general write path to an Agent.

## Decisions

1. A local application commits under its own writer. A mounted view reads
   that result. A disconnected peer path reports loss of access. It never
   redirects writes into the local app.
2. Where an app opts in, give a transfer Process only the source and sink
   it needs. Check actual endpoint access in its namespace. Pairing or a
   mount alias alone cannot select data for replication. If the required
   scope cannot be provided, leave the transfer unavailable.
3. The sender can observe a local commit, an intermediary accepting bytes
   or the destination acknowledging application. Report only the evidence
   available. A lost reply leaves the remote result unknown. An app may
   reconcile by looking up the original record or redelivering it to an
   idempotent import endpoint. Never retry arbitrary aP writes this way.
4. Keep imported material inert. Live Process state, open descriptors,
   approvals, credentials and mount grants remain local. An imported
   reference can be inspected under ordinary access checks.

## Risks / Trade-offs

No automatic offline behavior for existing mounts. Applications without
a durable intermediary wait for overlapping connectivity. Revocation
blocks further access through the revoked channel. It cannot retract
copies already delivered. App-specific conformance tests should use
opaque fixtures without importing another product's data model.
