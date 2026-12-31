# One scripting language for Alan

## Why

A computation tried in Code Mode should remain the same typed program
when saved, edited or composed. A user should never find half their
commands on a different language after an upgrade.

## What changes

- Use TypeScript for all script source in Code Mode and personal commands.
  Keep typed Rust extensions and existing bindings.
- Use the upstream nshs compiler and preserve the permission distinction
  between a read-only namespace and a pure function.
- Migrate the complete command library once. Preserve the original bytes
  and stop before publication if anything cannot be verified.

## Impact

Changes the tool contract, the command body tag and the desktop store.
Use disposable data for qualification. Do not activate a new daily build
or edit project source files on the user's behalf.
