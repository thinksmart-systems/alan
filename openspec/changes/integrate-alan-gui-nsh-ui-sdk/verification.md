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
