# Change a program from its result

## Why

I can ask Alan to compare two runs. If a retry changes what counts as
a regression, I want to change that calculation beside the original,
without asking the model to reproduce a serialized program or losing my place.

## What changes

Follow [ADR-0077](../../../../docs/adr/0077-self-hosting-personal-computing.md).
Start with a successful, explicitly retained, pure file evaluation and
a checked command. Review the exact proposal, try ordinary TypeScript or
typed Rust on the same input, compare and reverse the change. Make actions
discoverable from context. Test changing the interface itself with upstream
TSX in a separate experiment.

## Impact

The desktop consumes scoped Action evidence. The evaluator owns checking.
The person controls adoption. No new tool execution authority, global
registry, automatic effect replay, new author language or distributed package.
See [design](design.md) and [acceptance](tasks.md).
