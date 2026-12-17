# First task verification

On macOS 27.3 arm64, the operator chose to keep existing apps and use
the local account. The independence check is whether Alan needs an external
client to do the work. Codex and Antigravity were installed. Neither was
registered, invoked by Alan or used for inference.

- A1 covers both signed install variants and upgrades in [tasks](tasks.md).
- A3a used a freshly launched Alan Dev built from the GUI shipped through
  #1382. Process-local events drove the real controls. The test picker
  started at a disposable project containing copies of the repository's
  size baseline and check script. The user task asked for the exact line
  limiting state.rs. Cancelling the sign-in confirmation, reopening it and
  going back preserved the draft. The picker and project confirmation did
  not send it. The project granted read/write access. The task requested
  a read only.
- The existing OpenRouter connection ran openai/gpt-6.3-astra in the
  ordinary composer with memory off and limits of 90 seconds, three tools
  and four model requests. The rollout contained one user task, one
  successful file read and one final answer. The answer matched
  `apps/alan-gui/src/state.rs 2835` in the source. Both project file hashes
  stayed unchanged. The GUI reported about five seconds and USD 0.07.
- Separate local checks exercised folder cancellation and two simulated
  OAuth denials through the CLI loopback listener. A local Responses
  fixture reached a budget prompt with a one-tool allowance. After an
  explicit extension it completed. A fresh repeat with a two-tool allowance
  completed without intervention. A relaunch retained the connection.
  These checks do not establish a fresh browser login.
- Supplemental one-shot questions used the same source excerpt with
  no tools. Command Code matched. ChatGPT could not refresh credentials
  (HTTP 400 on connection test). OpenCode Go passed the connection check
  but generation failed. These are separate failures, not evidence of
  successful onboarding for those providers.

No live sign-out or fresh OAuth exchange, uninstall or clean OS trial was
performed. These checks do not count toward the formal daily-use sample.

## Native composer and distribution checks (2026-12-17)

- Relaunched Alan Dev at 1280 × 820 and 820 × 680 pt. Compared the
  transcript, receipt and composer edges, the approval trigger and the
  anchored menu. The local profile showed Smart. A disposable configuration
  showed Ask and GPT-5.4 high, with separate defaults for future chats.
  No live permission change was issued.
- A loopback Responses fixture reported 720 cached tokens out of 1,200
  input tokens and 48 output tokens after a 1.2 s delay. The running GUI
  showed 60% cache reuse and about 39 tokens/s. These synthetic values
  check the projection, not production throughput. Model wait is included.
  Tool execution and turns lacking measurements are excluded.
- Upgraded both A1 destinations from beta .204 to signed
  `0.1.13-beta.20261216.205` (`09476c8`). Checked artifact digests,
  app ticket, signatures, executable paths, the nine icon representations
  and native macOS renders. The packaged icon matched the source bytes.
  This distribution predates the composer changes above.
