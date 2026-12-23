## Context

The operator controls a scoped Agent through the existing Host. User text alone cannot define an executable acceptance policy.

## Decisions

- Persist one UUID-named file per objective under System Store services/goals. Bind the saved grant revision. Serialize replacement and checking with a stable sibling lock. Replace the file atomically after validating input.
- Reuse Host Mount identity checks, protected-path policy and bounded aP reads. Evaluate only explicit JSON assertions and file digests. Evidence identifies a snapshot and cannot certify subsequent edits.
- The MCP caller may attach the saved objective as quoted input on a forced follow-up at the same grant revision. The local verifier retains assertions and evidence. The controller correlates the independent artifact verdict with the exact submission on terminal wait. The caller explicitly chooses whether to request any further work.
- The supervised controller records the initial outcome before requesting a bounded correction. A separate local grader assesses the entire trajectory.

## Risks

Independent reads across files are not a transaction. Recheck after edits. A verified artifact does not establish complete semantic correctness, compliance with historical constraints or authority to continue.
