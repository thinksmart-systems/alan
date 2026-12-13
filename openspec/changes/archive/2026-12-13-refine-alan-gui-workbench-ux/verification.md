# Workbench verification

## macOS arm64, 2026-12-13

### Recovering an explicit command

A fresh CLI Host and the desktop client used a private home, runtime directory
and System Store. The test sent one explicit `!pwd` to the concrete Root and
waited for the matching submission ID. It closed Host stdin, waited for zero
exit and socket removal, and started a new Host with `--resume` in the same
isolated home. Both trials retained the command marker on the new Tape.

| Initial scope | First boot | Second boot |
| --- | --- | --- |
| `--no-auto-mount` | Input completed. Bash failed with exit 1 because the project was unauthorized. | Same failed receipt. No new submission or command. |
| `--cwd` with an empty disposable project directory | Input completed. Bash succeeded with exit 0 in the granted namespace. | Same successful receipt. No new submission or command. |

For each case, compare the Bash result bytes including the call ID. The
historical action must remain visible and excluded from current checks.
The new Machine had no input IDs, active, pending or waiting requests, and
its UI event file was empty. Startup may select a directory and record its
own action. A change in the total action count alone does not prove a replay.

The offline desktop harness also covers editing a command from a selected Tape.
It checks an explicit marker, the original body (including a leading `!`),
the boot, concrete Process and Tape revision. A prompt resembling a command,
a malformed frame, a stale selection or an occupied draft cannot populate the
composer. Editing changes only local text. Submitting uses the normal input path.

### Checking the selected candidate

Run the offline GUI suite in `apps/alan-gui`. In particular,
`selected_requires_the_same_branch_workspace_and_revision` tests selection
identity and `selected_conflict_never_borrows_a_siblings_proof` tests disjoint
checks when the selected candidate conflicts. These use controlled BranchFS
records. They do not execute a publication.

For the owner side, run `cargo test --locked --offline -p alan-os-host --lib cow_workspaces`.
The interrupted publication case verifies that inspection after restart
preserves late edits. These tests do not establish GUI authorization for sync,
restoration of workspace files or reversal of an external effect.

The hidden-window Root and child case is recorded in the
[desktop lifecycle verification](../2026-12-13-add-file-tree-native-alan-gui/verification.md).

### Implementation and evidence

- Selected delivery and action outcomes ([#1281](https://github.com/thinksmart-systems/alan/pull/1281), [#1298](https://github.com/thinksmart-systems/alan/pull/1298)). On the final
  implementation head, the standalone desktop suite passed 140 tests.
  A multi-line command with a successful-looking first line is still
  displayed. Its title cannot supply branch proof. Check the exit code,
  failure and cancellation states, later edits and current submission ID.
- Command recovery and draft isolation ([#1283](https://github.com/thinksmart-systems/alan/pull/1283), [#1284](https://github.com/thinksmart-systems/alan/pull/1284), [#1291](https://github.com/thinksmart-systems/alan/pull/1291)). Keep the
  original marker and outcome across restart. A lost acknowledgement
  does not resubmit. An existing draft keeps its own text and mounts.
- Pinned targets and rewind ([#1282](https://github.com/thinksmart-systems/alan/pull/1282), [#1286](https://github.com/thinksmart-systems/alan/pull/1286), [#1287](https://github.com/thinksmart-systems/alan/pull/1287), [#1288](https://github.com/thinksmart-systems/alan/pull/1288), [#1289](https://github.com/thinksmart-systems/alan/pull/1289), [#1290](https://github.com/thinksmart-systems/alan/pull/1290)).
  Compare the isolated old and new CLI runs. The old owner refused the
  conditional operation. The new one accepted the matching checkpoint
  and refused a stale retry. Rewind cannot undo files or external actions.
- Project Inbox and child state ([#1293](https://github.com/thinksmart-systems/alan/pull/1293), [#1294](https://github.com/thinksmart-systems/alan/pull/1294)). Replies for a different
  binding cannot acknowledge this project. A child waiting for input is
  independently visible while its Root is idle.
- Fixed handoff ([#1296](https://github.com/thinksmart-systems/alan/pull/1296), [#1297](https://github.com/thinksmart-systems/alan/pull/1297)). Exercise the Git preview and workspace
  tests with tracked and untracked bytes, binary content, changed grants,
  a superseded preview and base conflicts. The owner requires the actual
  selected handoff before applying. No new desktop sync capability or
  remote publication is implied.
