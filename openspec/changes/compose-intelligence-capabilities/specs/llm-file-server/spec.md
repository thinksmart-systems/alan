## ADDED Requirements

### Requirement: Evaluation and generation have bounded independent contracts

Callers SHALL discover supported operations in scope and enforce input bounds, schema, caller budget, timeout and cancellation. Record role, model, task version, result disposition, latency and metered cost or explicit unknown without exposing private evidence.

#### Scenario: The evaluator returns an invalid candidate
- **WHEN** a response is malformed, out of set, late or below a qualified threshold
- **THEN** discard it, account for incurred usage and use the safe deterministic path or ask the user

#### Scenario: Planning lacks a binding
- **WHEN** System 2 is unavailable or outside budget
- **THEN** preserve direct operation and expose the limitation without borrowing another Process connection or starting an unbounded fallback
