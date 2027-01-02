# Disposition

**Completed and archived (2027-01-02).**

Phase 2 (`add-codemode-proposals-and-intelligence`) has been implemented and
merged onto `origin/main` in two focused slices (`#1795` `9e66c18ad` Slice 2A
`Compute -> Propose` with taint-flush-before-dispatch and `mcp2fs`
`effect_id`/`schema_revision` validation; `#1858` `579dbe027` Slice 2B
budgeted `alan.llm.decide` and strictly read-only `alan.mcp.callReadOnly`),
synced into canonical `openspec/specs/ap-codemode/spec.md` and
`openspec/specs/mcp2fs-and-metrics-fileserver/spec.md`, and archived with its
verification ledger in `verification.md`.

---

### Historical Entry Disposition (Phase 1 Exit Gate Satisfied)

Phase 1 (`add-readonly-ap-codemode`) was merged onto `main` (`#1748`,
`#1758`, `#1760`), synced into canonical `openspec/specs/ap-codemode/spec.md`
and `openspec/specs/os-boundary-security/spec.md`, archived under
`openspec/changes/archive/2026-12-31-add-readonly-ap-codemode/`, and passed its
`>= 10`-task multi-model live A/B exit gate (see
`openspec/changes/archive/2026-12-31-add-readonly-ap-codemode/verification.md`
§3: across all 20 task runs / 40 live trials on `deepseek/deepseek-v4.1-flash`
and `moonshotai/Kimi-K3.1-Pro`, `-30.1%` turns, `-39.7%` tool rounds, `-82.9%`
tool calls, `-68.8%` live Tape bytes, `-37.6%` input tokens, `-13.7%` latency,
`19/20` vs. `18/20` overall exact accuracy with one zero-tool-call miss on Kimi
`T2`, `15/16` vs. `15/16` exact accuracy parity on `codemode`-invoked tasks,
and zero constraint violations).
