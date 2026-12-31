# Checks on Alan-authored commands

This change tracks product behavior. The [self-hosting qualification](../2026-12-31-qualify-alan-self-hosting/roadmap.md#order-of-work)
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

## Check helpers and find failures

A valid command stopped working when an author extracted a small JavaScript
helper. Reporting only a type or budget failure left the
author guessing where to edit. These changes affect the same evaluation
path. The author kept the shared deadline and capped actual JavaScript work
and helper calls. One slow socket or interrupted helper must not be
misreported as invalid source.

Run the personal-method-command tests in `tests/regression.rs` and
`tests/diagnostics.rs`, including the opt-in typed Rust test on macOS with
the stable wasm32-unknown-unknown target. An independent replay used batches
of 2, 63, 64, 65, 92 and 128 values for inline, JavaScript and Rust helpers.
All 18 agreed. A runaway loop and an excessive computation failed closed.
Five further rounds each ran 12 JS comparisons and both refusals. Retained
legacy inputs of 128, 1,023, 1,024 and 2,000 items still agreed with A.
This is bounded work on small values. Large data or a slow machine can
still exhaust the shared deadline.

Five withheld diagnostics covered nested failure, wrong type, mismatched
expectation, exhausted work and a compiler failure. Each identified its
location without echoing the planted private data. The example index is
zero-based. Review and replay exposed two potential leaks, from malformed
type input and from raw Rust source diagnostics. Alan repaired both.

| Change | Reviewed diff SHA-256 | Author's personal-method SHA-256 |
| --- | --- | --- |
| Helper | `dc85bb2b29e9131adbb74568af983c94c02d2c5bcb0d2551e17f680f9e3bb659` | `c3f957aa00ad2c20fd01f8779030579fa78ed5005c2987a2a060f31b19628a06` |
| Diagnostic | `5fcf73b6ebc564612555396eb5e854769097a252f725be4bdf64f78731218ca5` | `9074736d4fcdc541af263d75fc6eb4d2f026dc0bd2b8e416135063a64ce71263` |

## Locate a broken source file

When an author checks a file-backed command, a failure can occur before
the first example runs. For a missing file or an invalid source choice,
the checker now identifies the responsible definition and the module,
when known. This context comes from the failing lookup. It does not
change grant checks, input validation, file limits or execution.

Run the macOS alan-tools library tests matching `check_command` with
`alan-tools/codemode` and `alan-llm/all-providers`. Ten passed on the
candidate. The errors keep a safe reason and omit raw path and platform
diagnostics. Display labels accept letters, numbers, underscores, hyphens
and single internal spaces up to 64 bytes. Other names are hidden in the
diagnostic. This is a display policy, so it cannot reject a valid command.

B developed this follow-up while using the first five changes. A separate
check found unsafe labels and then over-redaction. B supplied the fixes.
All six privacy and three multilingual cases passed on C. On 16 unseen
invalid commands both builds refused all inputs. C named all failing
definitions and their modules where present. B located none. This is a
scripted tool comparison. The inputs do not measure a model's ability to
debug unfamiliar programs. See [the one-off workflow](reuse.md).
