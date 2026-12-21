# Step 3 verification

Operated runtime: macOS 27.3 arm64, Alan Dev, local Host, aP, stdio MCP
and RPC. The model was a deterministic loopback Responses fixture. These
are product regression checks under the [acceptance matrix](../../qualify-personal-daily-development/acceptance-matrix.md#product-regression-scenarios).
They contribute zero tasks to the formal daily-use sample.

## Integrated revision

Checked main `77d267f9` with Agents Monitor (`6a62b6db`). Built with
`cargo build --locked -p alan --bin alan`. CLI 0.1.13 SHA-256
`d51b325ec487aa5b3a42d921039591f09f19e091e473f014aab74d88d4c642db`.

- **B3 — revoke and resume.** Ran `python3 scripts/harness/probe_cli_mcp.py <alan> --verify`
  both with and without `--per-turn`. On boots `843596aa` and `6a7bd752`,
  takeover left the first input active and the second paused. Delegated
  submit and continue failed. Hand-back left the queue paused, and using
  the old control revision failed. Explicit continue produced exactly one
  request for each prompt in order. Both Tape inputs retained external origin.
- **C3 — replace a connection.** Started `alan host serve --ephemeral --no-auto-mount`,
  attached `alan rpc --attach --runtime-dir <dir>` and granted the waiting
  revision via `alan ns ctl`. RPC EOF left the Host live with delegation
  `none`. A replacement waited, the old grant returned `NoAccess`, and a
  fresh grant succeeded. Host EOF removed the socket. Both boots `459eac6b`
  and `2649d1a6` used PID 8. Attaching to the second with the first boot ID
  failed before opening the Process.

## Native desktop on the integrated revision

Used a fresh background launch, process-local AppKit events and NSH
snapshots. Compared the UI with `alan ns` reads of delegation, queue, Tape,
events and request files. Both Hosts had a Root at `/agent/8`.

- **B3.** On boot `8a3162de`, Agents Monitor takeover kept the active
  submission running. A delegated submit failed with `NoAccess`. Hand Back
  changed delegation from held to active while queue revision 7 remained
  paused with one waiting input. GUI IPC could not resume it. The native
  Resume queue action ran it once and emptied the queue at revision 10.
- **Guidance boundary.** Add to turn during a `list_dir` tool turn reached
  the next model request. Tape recorded the external prompt and desktop
  guidance separately. One completion covered both IDs. In two earlier
  trials, a final text response and a confirmation followed by completion
  left the guidance unconsumed. The Host reported failed steering in
  `machine/ui/events` and did not silently run it as another turn.
- **C1.** Before attachment, Quick Open showed boot `cc8682b2` and its
  Host PID. Its private prompt marker was absent from the snapshot, and
  Monitor listed only the attached Agent. Selecting that Host exposed its
  task. The discovery path reads Host status only. Live child coverage is
  from #1396 below.
- **C2.** While drafting in B, GUI socket approval was denied and A's
  request `r0` stayed pending. Monitor Review focused A. Allow once changed
  only A's request to answered. Repeating the decision via `alan ns respond`
  returned `NoAccess`. B retained its unsent draft and had no request.
- **C3.** Show desktop preserved the Host and its delegation. Stopping A
  made its namespace unavailable and its NSH focus eventually reported
  `lost` for that boot. B's `/proc` remained readable.

The locked standalone GUI tests passed (225 library and one launcher),
including the Monitor and Namespace draft cases. All seven AgentFS actor
view tests passed, including rejection of stale buffered writes at clunk.

## Earlier native evidence

- [#1396](https://github.com/thinksmart-systems/alan/pull/1396) (`1284257d`)
  exercised two boots sharing PID 8 and a live child at PID 9. Desktop
  guidance reached the next model request. Closing a tile or showing the
  desktop preserved the Host. With B's draft open, answering A left B
  intact. Repeating the approval failed. Both MCP and GUI socket attempts
  left a human confirmation pending until Allow once in the original tile.
- [#1449](https://github.com/thinksmart-systems/alan/pull/1449) (`fbdc428d`)
  checked committed input origin on reattachment and preserved unsent
  text across Diff, Escape and Tape navigation.

Client registration, live provider authorization, model quality and release
qualification remain separate.
