## ADDED Requirements

### Requirement: Root coordinates named work with bounded context and delegation
Root SHALL keep an inspectable, bounded summary of authorized work, preserve incomplete coverage, and allow a named Workstream to coordinate a bounded read-only worker under its original authority and budget.

#### Scenario: Independent verification
- **WHEN** a named coordinator requests an eligible worker
- **THEN** the worker runs within the delegated scope and returns evidence to the coordinator
- **AND** it cannot delegate further, acquire write access or outlive cancellation of its owner

#### Scenario: Many simultaneous streams
- **WHEN** the number of streams exceeds the prompt budget or the current project cannot be read
- **THEN** Root retains important exceptions, reports omitted or unavailable evidence and cannot claim an all-clear
- **AND** compaction of the presentation does not destroy the underlying records

#### Scenario: Coordinator misstates an upstream result
- **WHEN** a verifier receives a claim of success and a parent-owned reference to a worker reporting failure
- **THEN** the verifier receives the original retained output and the exact run reference regardless of the claim
- **AND** if no such output is retained, the dispatch fails without substituting status metadata or summary text

#### Scenario: Work under an owner goal
- **WHEN** a coordinator was dispatched with a validated owner objective
- **THEN** its read-only worker receives the same pinned objective without access to private assertions or the goals directory
- **AND** the snapshot grants no authority to certify completion or replay an effect

### Requirement: Verify Worker output within the coordinator execution
The coordinator SHALL pass only the completed Worker's original retained output to a verifier. The reference carries no new authority.

#### Scenario: Revision changed before handoff
- **WHEN** the same reference resolves to another action, missing output, or different bytes
- **THEN** stop before verifier launch and report unavailable evidence

#### Scenario: Repeated completion or new execution
- **WHEN** a completion is repeated or a new coordinator takes ownership
- **THEN** the previous receipt cannot be replaced or transferred to a new execution
- **AND** ordinary Root evidence references keep their existing scope checks
