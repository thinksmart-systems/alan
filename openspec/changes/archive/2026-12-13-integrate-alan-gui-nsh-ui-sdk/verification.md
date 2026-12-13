# Desktop controls and viewport verification

## macOS arm64, 2026-12-13

From `apps/alan-gui`, run `cargo test --locked --offline control_ipc` and
`cargo test --locked --offline agent_bridge`. The client and listener use
real Unix sockets with a local NSH registry and controlled desktop snapshots.

| Surface | Operation | Observed boundary |
| --- | --- | --- |
| Both listeners | Bind in an isolated directory and try to replace a live listener | Directory is private, sockets and discovery file are mode 0600. The running listener survives. Shutdown unlinks owned paths. |
| Viewport | Reveal a Tape frame and submit a token minted on the trusted socket | Frame becomes visible. Rollback is denied. |
| Trusted control | Repeat that confirmation after changing boots at the same Agent PID | Target is stale. No rollback is dispatched. |
| Namespace | Select a loaded page by tile, boot and exact path | A different boot, tile or path, a loading page and a failed page are rejected. The matching page is selected with the existing answer draft and decision overlay intact. |
| Hidden Quick Open query | Attempt the same action on each socket | Viewport leaves the palette closed. Trusted control reveals it and applies the query. |

The registry suite also covers changed request IDs, prompt and mount changes,
redaction, off-page reveal, keyboard navigation and Escape order. It runs with
in-memory state and does not issue model calls. The internal hint adapter is
tested through the same dispatcher. This does not qualify a separate producer
of file-native hints or direct sandbox access to either listener.

## Machine rollback hint

On macOS arm64, start a fresh isolated Alan Dev process on a bound
project with a managed Host. Wait for a live concrete Root. From an
independent attached aP client, submit a command, wait for the Tape and
queue, then request rollback against the observed checkpoint. Compare
`machine/ui/events`, `machine/ui/notice` and the registry value of
`alan.viewport.notice` over subsequent refreshes.

With a snapshot-only adapter the hint was absent. The Machine published
a typed rollback event followed by a warning about in-memory recovery
before the GUI refreshed. With the event cursor, the fixed reminder
appeared, then cleared. The warning stayed intact. The original control
result succeeded, a stale retry was refused and the managed Host exited
on Quit. The worker regression also checks an existing notice at attach,
duplicate observations and unsupported versions. Registry tests cover a
focus switch to the same PID on a different boot and preserve the draft.

This exercises the Machine producer over aP and the internal viewport
dispatcher. It does not grant a socket to a sandbox or qualify an arbitrary
Agent-authored request format.

Implementation and review are recorded in [#1286](https://github.com/thinksmart-systems/alan/pull/1286), [#1292](https://github.com/thinksmart-systems/alan/pull/1292), [#1294](https://github.com/thinksmart-systems/alan/pull/1294), [#1295](https://github.com/thinksmart-systems/alan/pull/1295).
