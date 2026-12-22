# Runtime ownership evaluation

Operated runtime: macOS arm64 with the combined in-tree Alan CLI, MCP over stdio, temporary homes and a synthetic project mounted through a disposable grant. No human profiles or credentials were mounted in the test namespace. The local metering transport held the provider credential. No external write or privilege confirmation was approved.

## Reproduction

Build with `cargo build --locked -p alan --bin alan`. Set `ALAN` to the absolute path of the resulting binary. Pass the key only to the opt-in invocations through `COMMAND_CODE_API_KEY`.

```sh
probe=scripts/harness/runtime_ownership.py
python3 "$probe" "$ALAN"
plan=$(python3 "$probe" "$ALAN" --plan)
python3 "$probe" "$ALAN" --live "$plan"
joint=scripts/harness/joint_recovery.py
plan=$(python3 "$joint" "$ALAN" target/joint-runtime release --plan)
python3 "$joint" "$ALAN" target/joint-runtime release --live "$plan"
```

Use a new output directory for each joint run. Frozen plans cover the executable, scripts, model and limits. The ownership probe caps each run at 24 calls, 1.5M tokens, USD 0.80 estimated and 420 seconds. Joint recovery caps each run at 64 calls, 2.5M tokens, USD 1.50 estimated and 900 seconds. Offline checks never require a provider.

## Observations

- Deterministic CLI. Reuse a previous turn's call ID as the third call of a two-call budget. Two echoes complete, the catalog shows a paused checkpoint, and restarting retains the pending budget question. This initially exposed a failure in directory selection. The selected directory was rejected and the retained command failed from `/`. After the fix, explicitly selecting the granted directory dispatches no work. Extending the budget runs exactly the remaining read with the reused ID and returns the expected file contents.
- Command Code DeepSeek V4.1 Flash. Three separate documentation searches returned the expected matching lines. A read, edit and read-back produced the expected bytes. The privilege request stopped at a Tool escalation confirmation with no executed command. The initial exploratory run used 9 requests and 66,600 tokens. The run with executable assertions used 9 requests and 67,058 tokens.
- Joint recovery with the same model. Two edits completed before two separate interruptions. Each revocation caused a real read refusal. Eleven intervening turns and compaction separated the interruptions. On recovery the investigation performed a single read. After explicit release the model made one edit and read it back. File checks, interruption signals and the post-compaction request evidence passed. This run used 48 requests and 436,679 tokens.
- Combined CLI SHA-256 `e426a6831d284b0411759fb86a1e6431a06e2cdd434e7ce97845dbd3325b3120`. Ownership plan `96e3bb53c2888bda260ca7c44ec3b2c244609003e053e80f0ea514b1b58c1b23`. Joint plan `5553f647e981035a5f3daa744eea696546576cd6c14f4f04fd28ee86fe16d6c9`.
- Live total across these runs was 66 requests and 570,337 tokens. Estimated cost was USD 0.264917 using the harness rates without cache discounts. Actual billing may differ.

## Limits

These are bounded observations on one model. Failure rates and external exactly-once guarantees are outside their scope. The controlled provider forces ID reuse. Typed retry classification, delegated capabilities, workspace isolation, MCP manifest rules and routefs behavior are covered by deterministic tests. The Apple guest integration requires a running container service and guest image and remained ignored. No live GUI qualification or 14-day daily-use qualification is claimed.

The combined tree passed `just verify` with a worktree-local Cargo target, `TERM=xterm-256color`, `COLORTERM=truecolor` and `NO_COLOR` unset. The workspace reported 4,909 passing tests and 21 ignored tests. The separate smoke replay also passed. On this machine an inherited `NO_COLOR=1` caused the existing terminal startup frame assertion to time out. Running `cargo test --locked -p alan-terminal-ui --test pty_e2e` reproduced the difference with four of five passing under that setting and all five passing with the color terminal. The terminal assertion and renderer were unchanged.
