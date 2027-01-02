## ADDED Requirements

### Requirement: Evaluation receipts record lossless EffectClass for frozen-vs-live separation

Alan SHALL tag `codemode` and `check_command` receipts with composable `EffectClass`
(`Pure` or `Observed { namespace_reads, budgeted_decisions, read_only_mcp, proposals }`)
plus input and receipt digests so any non-`Pure` run preserves all receipts and refuses
automatic pure replay.

#### Scenario: Combined decision and read-only MCP run preserves all receipts

- **WHEN** a single `codemode` script calls both `alan.llm.decide` and `alan.mcp.callReadOnly`
- **THEN** retained metadata records `Observed` with both `budgeted_decisions` and `read_only_mcp` receipts (including decision counts and `third_party_mcp` taint)
- **AND** offline pure comparison refuses to replay either live call automatically

#### Scenario: Async namespace read or proposal run is never tagged Pure

- **WHEN** an async `codemode` script reads `alan.ns.*` or emits `alan.propose` without calling `alan.llm.decide` or `alan.mcp.callReadOnly`
- **THEN** retained metadata records `Observed` with `namespace_reads` or `proposals` set
- **AND** offline pure comparison uses only frozen observed inputs and refuses silent re-execution

### Requirement: Command checking surfaces sanitized Rust diagnostics and co-programming ops

`check_command` SHALL expose `inspect`, `evaluate`, and `propose` (with batch
counterexamples) over `method/requests.rs`, surface path-free sanitized Rust compile
diagnostics including `fn apply` mismatches, and permit pure checks without a project
grant.

#### Scenario: Rust entry-name or compile error returns safe diagnostics

- **WHEN** an Agent builds typed Rust without `fn apply` or with a compile error
- **THEN** `check_command` returns sanitized guest line, column, and `fn apply` guidance
- **AND** no raw Host OS paths, temp directories, or environment values are exposed

#### Scenario: Pure co-programming runs without a project mount grant

- **WHEN** an Agent calls `inspect`, `evaluate`, or `propose` on inline source or a pointed pure evaluation outside a project directory
- **THEN** `check_command` runs under pure budgets without requiring `is_project_grant(cwd)`
- **AND** `{file: ...}` hydration still requires an active authorized project grant
