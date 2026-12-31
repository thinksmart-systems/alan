# Disposition

**Unlocked (Phase 1 exit gate satisfied).**

Phase 1 (`add-readonly-ap-codemode`) has been merged onto `main` (`#1748`,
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

Phase 2 implementation may now proceed per `proposal.md`, `design.md`, and
`tasks.md`.
