# Qualify Workstation execution and its evidence

## Why

A successful backend probe tells the user little about where a command ran,
which files it could change or whether the installed Guest can build the project.
A faster clone can also leave a developer waiting longer for the first build.

## What Changes

- Carry observed command isolation through Process files and durable replay.
- Verify native development with real tools and current grants on macOS and Linux.
- Preserve full CoW input and recoverable delivery for linked Git worktrees.
- Qualify read-only Guest FUSE and the shipped offline toolchain independently.
- Bind the filesystem work in #1824 to one candidate and comparable measurements.

## Impact

Extends `container-execution-arena`, `os-sandbox-enforcement`, `host-mount-service`
and `runtime-harness-contract`. The existing Host, Process, Workstream and
rollout owners keep their responsibilities. No new command plane or release gate.
