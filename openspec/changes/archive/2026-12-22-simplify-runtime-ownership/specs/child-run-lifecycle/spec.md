## MODIFIED Requirements

### Requirement: Foreground Root supports in-instance asynchronous workstream concurrency with tiered write isolation
Foreground Root SHALL run multiple child workstreams asynchronously while staying responsive. Read-only streams SHALL run concurrently. Routine writes on the same Host Mount SHALL serialize via a single-writer queue. Concurrent long-running writes SHALL isolate in an on-demand Host workspace with narrowed write grants and explicit merge handoff.


#### Scenario: Read-only workstreams run concurrently while Root stays interactive
- **WHEN** Root dispatches two `read_only` research workstreams asynchronously
- **THEN** both child Agent Processes execute concurrently inside the foreground instance
- **AND** Root continues accepting and responding to subsequent user prompts

#### Scenario: Routine write workstreams serialize on the shared working tree
- **WHEN** a second routine write workstream targets a Host Mount currently held by an active `shared_queue` writer
- **THEN** it waits in the per-grant FIFO writer queue until the first writer completes and releases the lock

#### Scenario: Concurrent long-running write workstreams isolate via git worktree
- **WHEN** Host selects the Git fallback for concurrent work on an eligible repository
- **THEN** Host creates an isolated Git worktree and returns a write grant narrowed to that worktree
- **AND** completion returns a merge handoff without implicitly changing the primary working tree

#### Scenario: Concurrent long-running writes use Host isolation
- **WHEN** a workstream requests isolation on a repository with an active writer
- **THEN** Host allocates an isolated workspace using a native clone or supported Git fallback and narrows the child write grant to that workspace
- **AND** the child returns a diff and merge handoff without implicitly applying changes to the original
