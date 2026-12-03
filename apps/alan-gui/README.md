# Alan GUI v0.1 preview

A fixture-only NSH 0.8.0 workbench for macOS. No live Alan instance, file writes,
network calls, credentials, PTY, or background service. `alan attach…` displays
an example CLI invocation; it does not open a terminal or run a command.

From `apps/alan-gui/`, with the dependencies already in Cargo's cache:

```sh
cargo check --offline --locked
cargo test --offline --locked
cargo build --offline --locked
CARGO_NET_OFFLINE=true nsh check
```

For interactive preview on macOS, use `cargo run --offline --locked` in a desktop
session. `⌘K` opens the command list, `Esc` closes it, and the X-Ray toggle
reveals namespace source references. All project, process, and budget data are
illustrative. No TypeScript project is needed to build or check this Rust root.

This directory has its own Cargo workspace and lockfile; it is not a member of
Alan's CLI workspace. See the [OpenSpec design](../../openspec/changes/add-file-tree-native-alan-gui/design.md)
for the live integration gates and the distinction between check, build, and
native UI acceptance.
