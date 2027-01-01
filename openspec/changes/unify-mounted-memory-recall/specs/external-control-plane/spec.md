## ADDED Requirements

### Requirement: RPC memory recall uses the attached Process
`alan rpc` SHALL read `/memory/recall/<query>` from the target's namespace for `memory_recall`,
returning `query`, the actual `path` and the Store array as `result`. It SHALL preserve literal UTF-8
and internal spaces in a single trimmed path component and reject empty, dot, dot-dot, slash,
CR, LF, NUL and over-limit input. It MUST NOT retry against the operator's multi-domain view.

#### Scenario: An independent Process is attached
- **WHEN** Root is bound to A and an RPC client attached to B queries `项目 build`
- **THEN** the correlated response contains only B's ranked results
- **AND** an unavailable Store or invalid query produces a structured error
