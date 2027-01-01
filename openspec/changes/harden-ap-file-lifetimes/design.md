## Decisions

1. Keep commit policy in the file owner. Share checked chunk placement across equivalent writers such as AgentFS and RouteFS. Preserve sequential and offset writes, seeded edits, per-file limits and phase-specific errors. A rejected chunk invalidates the document even if a proxy rejects it before forwarding. Continue a legitimate short write at the accepted offset. Zero progress on nonempty input or an excessive count aborts the document. Never hide a later rejection as progress.
2. Carry `Discard` through aP requests, FileServer, actors, mounts and proxies. Share release internals only where effects match. On failure, cancellation or drop, clients release owned fids without commit. Transfer responsibility once when dispatching an explicit `Clunk`. An unanswered commit leaves an unknown outcome.
3. Put the wire-to-private fid map in the exporter shared by the App SDK and Host. Reserve a fresh backing identity before async allocation. Root anchors walks. Isolate mutable root state. On shutdown stop admission, cancel blocked reads, settle pending allocations and discard survivors. Keep this responsibility alive across outer task cancellation. Already accepted commits finish independently of reply delivery.
4. Use a new value of the required request `op` for Write, for example `write_v2`. Old decoders reject that value and new decoders reject legacy `write`. Never downgrade on failure. If an operation can stage a document before its first write, guard that operation too. An optional flag on Clunk can be ignored by old decoders. Keep tags, newline framing, transport preambles and ordinary read operations unchanged.
5. Keep stream end and retention with the producer. Order Process IO and replay before invoking observers outside locks. Keep the existing exit record available after reclaiming transient subscribers and ancestor references.
6. Batch bounded reads within the encoded frame limit. Build a union listing once per open with first-seen membership and mount order. Check live authority before serving another page. Measure before considering any codec change.

## Trade-offs

Mixed versions can require a peer upgrade for writes. A dropped connection cannot roll back immediate control writes, stream appends or completed creates. Cleanup never removes a created object to compensate. Kernel dependencies remain unchanged.
