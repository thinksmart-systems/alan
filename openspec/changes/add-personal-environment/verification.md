# Personal environment verification

## Project memory and mounted control files

The original service fixtures exercised the flat server directly. Both
authorized control writes failed with NotFound when the same tests used
a Client view of AgentRootFs. Walking a control requires stat before
open. Report an empty document between commands. The mounted tests now
exercise actual writes, stale revision, redaction, deletion, wrong-project
recovery and ephemeral denial.

A local CLI probe started real Hosts under a private System Store.
Before domain selection, B returned A's marker via
`/agent/history/summary` despite distinct bindings. After selection,
A and B started at slash with PID 8 and retained distinct marker values
across seven boots. The unbound and ephemeral observations had no
project value. The two files landed under separate opaque project
keys. No legacy default content was migrated. The host CLI regression
uses a local attachment, the actual summary control and clean stdin EOF.

For a separate recall check, use a scripted loopback provider, fresh
Hosts and the same continuity question in each domain. Inspect the
actual generation requests. A's first generation included only A's
marker, B's included only B's. Neither marker appeared in the unbound
or ephemeral requests, or any of the subsequent memory planning
requests. This tests automatic recall with synthetic data, without
claiming a live provider or migrating an existing store.
