# Run TypeScript directly on the upstream nshs VM

## Why

A computation tried in Code Mode and saved as a command should keep
its meaning. Today we check TypeScript with nshs, emit JavaScript,
then maintain two sets of bindings for a separate interpreter. A
different execution engine can also change an accepted command.

## What changes

- Check and execute TypeScript with the native nshs interpreter in
  the existing confined workers. Keep the OS process boundaries.
- Verify pure command data, explicit imports and async broker calls
  against the previous executables before retiring them.
- Remove Alan's QuickJS dependencies and JavaScript adapters. Keep
  Rust extensions, proposal approval and recovery under their owners.

## Impact

Code Mode and the offline evaluator change. No new grants, application
installer, desktop renderer changes or new language mode. Existing
sources, examples and revision identities are inputs to qualification.
