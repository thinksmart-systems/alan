# Unify programmable commands

## Why

Phase 4 required an operator to provision a build session. Only one of five
authors succeeded on its first attempt. Authors learned an expression
language and implemented JSON parsing in Rust. Ordinary built-ins still live
apart from the commands a person can change.

## What Changes

- Use Code Mode JavaScript on explicit values and ordinary typed Rust
  functions. Freeze the old expression vocabulary.
- Let an authorized author edit files, check and compose independent sources
  without a manually timed compiler session. Keep acceptance with the user.
- Put two shipping behaviors on the same inspection and replacement path.
  Find commands by name and migrate old definitions with replay and recovery.

## Impact

Desktop, program tooling, tests and evaluation. No automatic promotion of
live Code Mode scripts, new filesystem authority, network or kernel changes.
