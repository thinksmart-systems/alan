## 1. Desktop entry
- [x] 1.1 Reuse the blank tile, draft and existing submission path.
- [x] 1.2 Preserve the draft through explicit project choice and CLI-owned sign-in.
- [x] 1.3 Exercise a first command without a configured model. Verified with `!pwd` from a clean Alan Dev draft on macOS arm64. The Host completed the command. The matched action displayed its directory and exit code in Chat.
- [x] 1.4 Match native typography and group Quick Open. Verify that Down crosses a heading and Up from the first option scrolls to the last option.
- [x] 1.5 Keep the draft composer in the conversation column. Verify the project, command and external agent actions at minimum and wide window sizes and run `!pwd` from the command action.
- [x] 1.6 Verify a new chat in the same project (⌘N) and a new chat without a project (⇧⌘N). In Alan Dev, two separate project instances each displayed only their own command. The third draft had no project.
- [x] 1.7 Verify adaptive widths at 820, 931 and 1440 pt. In Alan Dev, reveal a third conversation, toggle Fill and Fit and return through Quick Open. Check the square composer with an empty draft, `!ls`, a retained draft and a real `!pwd` sent with the pointer.

## 2. Qualification
- [x] 2.1 Verify install and upgrade executable identity and CLI-only use (A1). On macOS arm64, ran `scripts/install.sh` with `--app` and `--no-app` in separate empty destinations. Upgraded each in place from signed stable `0.1.12` (`5fa10f2`) to signed `0.1.13-beta.20261216.204` (`3465bd8`). Verified archive checksums, code signatures, app ticket, bundle version and changed GUI and CLI hashes. The app link resolved to `Contents/Resources/bin/alan`. The standalone install retained a regular executable without an app. Both reported the expected version and commit.
- [ ] 2.2 Run a real first task through cancellation, retry, project consent, one submission and independent answer verification (A3a). Alan Dev preserved the task through cancelling the pre-browser confirmation, reopening it, cancelling the folder picker and confirming a disposable project. No automatic submission was observed. This did not exercise OAuth cancellation or a model response. Repeat with neither external client installed and complete the authenticated turn.
