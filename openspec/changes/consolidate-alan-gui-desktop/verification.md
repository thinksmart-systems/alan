# Desktop consolidation verification

Operated runtime: macOS arm64. The GUI builds outside the CLI workspace.

## Source accounting

Compare the final Rust sources with the Phase 2 archive using
`git diff --numstat 49327ade HEAD -- apps/alan-gui/src`. Across 21 files
the result is 1,018 insertions and 3,625 deletions, a reduction of 2,607
lines including tests and the extracted modules.

| Source | Before | After |
| --- | ---: | ---: |
| canvas.rs | 3,637 | 2,772 |
| state.rs | 3,226 | 2,857 |
| rail.rs | 1,587 | 0 |
| inspector.rs | 1,163 | 934 |
| lib.rs | 1,640 | 1,489 |
| workstream_form.rs | 0 | 387 |
| decision.rs | 0 | 194 |
| state/choices.rs | 0 | 215 |

The separate form retains named work creation and isolation choices.
The two decision surfaces share answers. Settings, stage and launch
preferences use the same wire values as the automation controls.
Eight existing files above 1,000 lines remain in the ratchet. New files
have no exemption.

## Reproduction and scope

- In `apps/alan-gui`, run `cargo fmt --all -- --check`,
  `cargo clippy --locked --offline --all-targets -- -D warnings`,
  `cargo test --locked --offline`, `cargo test --locked --offline --example live_smoke`
  and `CARGO_NET_OFFLINE=true nsh check`. All passed, including 148 library
  tests and the live smoke example test.
- From the root run `scripts/check-rust-source-size.sh` against the previous
  commit and `bash scripts/test-governance-scripts.sh`. Both passed. The
  cases include a same-size edit at 1,500 lines, new and increased debt,
  shrinkage and removed files.
- Fresh isolated Alan Dev launches used a temporary bound project, a
  scripted provider and app-local keyboard and accessibility events.
  The controls were inspected through the trusted socket. No user project,
  production provider, real Finder volume or published release was required.
- From an Agent, press ⌘K, Down and Return. The selected view changed from
  Agent tile 1 to Namespace tile 2 at `/` on the same boot. Reopen the
  palette and type Inspector. Return reveals the two-tab Inspector.
  Context exposes the explicit Finder command. Selecting Usage through the
  trusted control did not change the selected Agent.
- ⌘E and ⌘⇧E seeded Agent and project searches. ⌘0 hid and restored the
  original tile and PID. Quick Open → New workstream revealed name, goal,
  persistence and isolation controls. Escape closed the form.
- With a background child awaiting input, select it in Quick Open, answer,
  return to Root and keep the result. Resume produced a new child on the
  same named stream. A separate Fork run kept two distinct persistent
  streams. The app exited normally and each managed Host stopped.
- Channel B exposes nine controls including read-only focus. Regression
  checks cover denial of privileged actions, retired controls, stale
  selections, hidden work and quit accounting.
