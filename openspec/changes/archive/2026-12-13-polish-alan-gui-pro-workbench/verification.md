# Compact desktop navigation

## macOS arm64, 2026-12-13

A fresh native NSH development process used a private home and the standard
desktop with the sidebar closed. An in-process AppKit driver resized the
content area and measured 948 points of width every two seconds during the
switches. The test operated Quick Open through the trusted local control
socket. It never opened Namespace.

1. With only the Root tile visible, use the [local background
   fixture](../2026-12-13-add-file-tree-native-alan-gui/verification.md). The Root
   finished its input on tile 1. The pending human request appeared without
   switching focus.
2. Set the Quick Open query to the child's concrete path. The results included
   both the decision for that boot, path and request ID and the Agent. Select
   the Agent. Focus moved to tile 2 and the request remained pending.
3. Answer that request through the client. Keep the child's next provider
   response pending. Its session changed from “needs you” to “running”.
4. Open Quick Open again. Its window entries were the two existing Agent
   tiles. Select the first one. Focus returned to the original idle Root
   tile on the same boot with the child still running.
5. Close the window and request Quit. The system bar and Quit summary both
   reported one running task. Cancel, retry and confirm. The application
   exited with status zero and the managed Host ended.

The offline palette tests additionally cover 34 Processes, stale targets and
two boots sharing a directory. This exercise covers navigation and activity.
It is not a screenshot review of every theme or physical keyboard input.

Implementation and review are recorded in [#1287](https://github.com/thinksmart-systems/alan/pull/1287), [#1293](https://github.com/thinksmart-systems/alan/pull/1293), [#1294](https://github.com/thinksmart-systems/alan/pull/1294).
