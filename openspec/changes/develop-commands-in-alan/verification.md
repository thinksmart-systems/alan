# Checks on Alan-authored commands

This change tracks product behavior. The [self-hosting qualification](../qualify-alan-self-hosting/roadmap.md#order-of-work)
also requires running two generations, recovery and independent review.
A local check here cannot establish that claim.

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
