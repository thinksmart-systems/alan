# Workstream continuity verification

## macOS arm64, 2026-12-13

### Live history across boots

On macOS arm64, start two isolated CLI Hosts in the same bound project
with distinct runtime directories. Leave the first Root idle after an
explicit command. Prevent the observing Host from updating the default
selector. Inspect the first rollout from the second Host. While the
original writer was live, two further launches previously accepted both
`--resume=<id>` and the default `--resume`. With writer ownership enabled,
the catalog still listed that history with `live: true` and both launches
refused recovery. After clean EOF the same row reported `live: false`.
Explicit selection started a new boot and its Tape included the previous
command. The successful Hosts all reused PID 8 and exited zero.

The engine regression checks that dropping a recorder clone cannot
release the writer lock prematurely. The service test changes ownership
after a successful lookup and checks both ID and exact path. This tests
cooperating Unix binaries, without proving ownership for older binaries.

A scan between creation and the next poll of the recorder previously
acquired a shared lock on the empty file. Check that the first visible
name already has a complete header and excludes that lock. A second
publication to an occupied name must leave the original bytes intact.
