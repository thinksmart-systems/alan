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

## Live results

Command Code served DeepSeek V4.1 Flash. The first run explored the prompts. Both subsequent builds included the review fixes. The last build used the runtime merged at `85dcd82b`. Each joint run used the release scenario.

| Build and scenario | Requests | Tokens | Estimated USD |
| --- | ---: | ---: | ---: |
| Initial exploration | 9 | 66,600 | 0.031214 |
| Initial ownership assertions | 9 | 67,058 | 0.031518 |
| Initial joint recovery | 48 | 436,679 | 0.202185 |
| Review fixes, ownership | 10 | 67,642 | 0.032200 |
| Review fixes, joint recovery | 48 | 431,260 | 0.198457 |
| Merged runtime, ownership | 11 | 67,766 | 0.031956 |
| Merged runtime, joint recovery | 48 | 440,057 | 0.204892 |
| **Total** | **183** | **1,577,062** | **0.732422** |

Estimates use the harness rates without cache discounts. Actual billing may differ. The final CLI SHA-256 was `10fb18b98ad381a7bf0d31c5d51380387b58dbc2ef34b43a2a8ab6a440960ce7`. The frozen plans were `4030b388548f13f684447967a65c61644c4e6c26cf185874b659d414e21df385` for ownership and `c3d4ea9c9dfac27c3f4970a72639f93261b0d10227d0e542804a1ee86643a6a0` for joint recovery. A different build requires fresh plan digests.

## Observations

- **Budget recovery with a deterministic provider.** The third call under a two-call budget reused a previous turn's identifier. Two echoes completed, history showed a paused checkpoint, and a restart retained the budget question. The first attempt exposed a directory selection failure that left the command running from `/`. After the fix, selecting the authorized directory left the question pending. Extending the budget ran only the remaining read and returned the expected contents. Separate CLI history checks showed completed entries for successful `pwd` and `cd` commands and an attention state for `false`.
- **Literal text and real operations.** The three documentation searches for `mkfs`, `sudo` and `.git/hooks` returned their expected lines. A read, edit and read-back produced the expected bytes. The privilege request stopped at a Tool escalation confirmation without running the command. The executable pipeline and process substitution examples were evaluated as policy fixtures only.
- **Joint recovery.** Each interrupted turn made one edit before cancellation. Each revocation caused a real read refusal. Eleven intervening turns and compaction separated the interruptions. After recovery the investigation made a single read. Explicit release produced one edit followed by a read-back. Assertions checked file contents, interruption signals and post-compaction requests. No extra mutation was observed.

## Limits

These are bounded observations on one model. Failure rates and external exactly-once guarantees are outside their scope. The controlled provider forces ID reuse. Typed retry classification, delegated capabilities, workspace isolation, MCP manifest rules and routefs behavior are covered by deterministic tests. The Apple guest integration requires a running container service and guest image and remained ignored. No live GUI qualification or 14-day daily-use qualification is claimed.

The final `just verify` used a worktree-local Cargo target, `TERM=xterm-256color`, `COLORTERM=truecolor`, `NO_COLOR` unset and `RUST_TEST_THREADS=2`. The workspace reported 4,960 passing tests and 21 ignored tests. The separate smoke replay also passed. `cargo machete` reported no unused dependencies. `just formal-check` passed four trace tests and both bounded simulations.

Two earlier runs exposed environment-sensitive tests. With `NO_COLOR=1`, four of five terminal PTY tests passed and the startup frame assertion timed out. All five passed on the color terminal. Under load, a Unix socket fixture failed to write a helper PID file within its one-second startup window. The unchanged test passed three times alone and during the two-thread workspace run. Neither assertion nor timeout was relaxed.
