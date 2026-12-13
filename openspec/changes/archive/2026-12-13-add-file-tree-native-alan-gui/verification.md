# Desktop lifecycle verification

## macOS arm64, 2026-12-13

The development build used the native NSH application with an isolated home,
runtime directory, control socket and application ID. Each run started a fresh
process. A test-only AppKit driver sent close and terminate requests to its own
window and activated the matching accessibility element. The CLI served a
temporary project without automatic mounts or resume updates. The basic tests used no model. The background case used a scripted HTTP
provider on loopback with a temporary profile and a dummy key.

| Scenario | Observation |
| --- | --- |
| Hidden window | The window disappeared. The managed Host retained its PID and the application still answered control snapshots. |
| Cancel Quit | Terminate restored a key window. The confirmation changed from closed to open. Closing it canceled the quit, with the same Host still alive. |
| Confirm Quit | A second terminate reopened the confirmation. Stop & Quit ended the application with status zero and the managed Host exited. |
| Two boots with the same Root PID | A second run used both `--attach` for an externally owned Host and `--open` for an app-owned project. Focus snapshots showed distinct boot IDs and the same `/agent/8`. |
| Failed status | A wrapper returned 7 after the managed Host itself exited cleanly. The application displayed “Shutdown could not be verified” and waited for Quit Alan. The external process and its socket remained live until the test closed its separate stdin. |
| Interactive terminal | A separate ephemeral CLI ran on a pseudo-terminal. The initial focus snapshot named its boot and `/agent/8`. Focus later switched to the managed boot at the same path. After failed-status acknowledgement and GUI exit, a fresh GUI probe still reached the terminal Host. The CLI exited zero on a separate interrupt. |
| Idle Root and blocked child | The Root's correlated input completed. Session status was idle while Needs You identified `/agent/9/requests/r0`. Close hid the window. The system bar and restored Quit dialog both read “0 running · 1 waiting”. Cancel preserved the Host PID. Confirmation ended the Host and the app exited zero. |
| Selected child exits | Focus switched to the waiting child. A reply to that exact request let it complete. Focus retained the same boot and `/agent/9` with link `lost` and session status `exited`. The picker retained Root. An explicit selection restored `/agent/8` live on the same boot and cleared the incomplete summary. |

The nonzero exit is fault injection. It tests the reporting path without
simulating an actual storage failure. The first external endpoint used piped
input. The pseudo-terminal run verified interactive ownership separately.

## How to repeat

1. Use the isolated development application and the real-window verification
   lock. Open a fresh project. A fresh Machine without admission evidence can
   legitimately have unknown queue state. Check that the stop summary discloses
   incomplete coverage.
2. Record the managed Host PID and boot from the private test runtime. Close
   the window, request Quit, cancel, request Quit again and confirm. Verify
   process lifetime and the confirmation state after each action.
3. Repeat with a separately launched ephemeral Host. Attach to its runtime
   directory explicitly. Force the managed launcher to report a nonzero exit
   after forwarding EOF. Verify that the failure appears before application
   exit and that external work remains reachable.
4. Repeat with `alan --ephemeral --no-auto-mount` on an isolated interactive
   pseudo-terminal. Verify both boot IDs via `alan.session.focus`. Probe the
   external runtime after GUI exit before closing the terminal.
5. Use a local scripted completion to request a read-only, one-off background
   researcher via `spawn_subagent`. Return `request_user_input` with a single
   question for the child and a final response for Root. Wait for the specific
   Root input completion and a peer refresh. Verify the source in
   `alan.yield.current` and compare the system bar with the hidden-window
   termination prompt. Cancel and retry.
   In a separate launch, select that child, answer its specific request, allow
   it to finish and compare the focus fields, session status and available
   targets before and after explicitly returning to Root.
6. Run the offline GUI tests for missing children, stale or partial coverage,
   an idle Root with a busy peer, startup races and shutdown timeout. Keep
   headless observations separate from native acceptance.

These observations cover the managed shutdown and control paths. They do not
qualify a release, promise durable pending inputs or certify a detached worker.

Implementation and review are recorded in [#1278](https://github.com/thinksmart-systems/alan/pull/1278), [#1280](https://github.com/thinksmart-systems/alan/pull/1280), [#1282](https://github.com/thinksmart-systems/alan/pull/1282), [#1284](https://github.com/thinksmart-systems/alan/pull/1284), [#1285](https://github.com/thinksmart-systems/alan/pull/1285), [#1288](https://github.com/thinksmart-systems/alan/pull/1288).
