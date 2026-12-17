# Step 2 verification — 2026-12-17

[PR #1392](https://github.com/thinksmart-systems/alan/pull/1392) merged as
`7814cb63`. All 17 changed paths matched reviewed head `89b43dd0`. The
review fix preserves model tool ownership using the engine's submission ID.
The MCP lifecycle test queues two tool-using turns and checks the returned
answers, tool calls and owners together. The current head passed 14 checks
including the Ubuntu and macOS suites. Three unrelated checks were skipped.

Operated runtime: macOS 27.3 arm64. Built the merged CLI with
`cargo build --locked -p alan --bin alan`. SHA-256
`f2449c5eac27a74698de3d15800a4706da8111195cb88cf8198404c6e6551489`.
Replayed both [Step 2 probes](../../qualify-personal-daily-development/pilot-results.md#step-2-command-and-wait-regression--2026-12-17)
on that binary. Both passed project and refusal checks, subsequent-boot
revocation, exact output reconstruction, exit 7 followed by exit 0, and
distinct responses after timeout with one model fixture request per answer.

The probes use real shell processes and a loopback model fixture. Desktop
handoff, external client installation, live unmount and formal daily-use
qualification remain outside these results.
