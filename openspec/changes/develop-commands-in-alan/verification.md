# Checks on Alan-authored commands

This change tracks product behavior. The [self-hosting qualification](../qualify-alan-self-hosting/roadmap.md#order-of-work)
also requires running two generations, recovery and independent review.
A local check here cannot establish that claim.

## Move an existing rule to ordinary source

The migration offered for supported legacy field projections now emits
ordinary JavaScript. It also handles nested paths and checks missing and
mistyped values. Retain the existing interpreter for old revisions and
unsupported rules. The comparison and owner decision stay in front of
any change to a live binding.

A separate build replayed 80 observations against the old evaluator and
the actual migrated JavaScript. All 30 successes and 50 refusals agreed.
Desktop tests covered nested data, live inputs, changed examples, a pinned
predecessor, review and undo. The first translation carried over a second
expression evaluator. Alan removed it on review. The score covers the
tested subset only.

- Reviewed diff SHA-256 `0ea070035f23c3e378395f1ca483da1a2775a44153ccea6cc518864989753d7d`
- Author's personal-method SHA-256 `9269731e7a42c031b4478ba2f139cf745251dd553f30d9683fa89879a226600d`

## Discover the contract

A fresh foreground Alan built from `c76ca8bf52e841c0c8c8b3cc368cfc3b892c5b29`
worked through its ordinary read, edit and shell tools. The first attempt
described the work object but conflated the results of different consumers.
After review Alan retained the old string and added a separate contract.
No operator edits to the Rust patch.

Replay with `personal-method '{"op":"discover"}'` and run the alan-gui
library tests matching `discover_work_contract_matches_real_projections`
and `shipped_commands_reuse_the_editor_preserve_distinct_types_and_restore`.
Both passed in a separate build on macOS. The author and verifier binaries
returned identical discovery bytes. The tests use real projection code
with synthetic observations, including incomplete evidence and labels.
They do not test the rendered window or prove model comprehension.

| Item | SHA-256 |
| --- | --- |
| Author CLI | `67f8f54895a4c26260731df3658bf6e5930efe2dfc61b56e624d059a8ffed84f` |
| Author's personal-method | `85730ca93a1e9f86799403b15d763027bb7aea929e7aa3beb3b0e52fc76628ec` |
| Reviewed product patch before integration | `814f6fd56027e8eacf0c8494d6efa86180102615c4b183f27dca02b55bcd26c8` |
