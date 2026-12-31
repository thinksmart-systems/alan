# One checked transition

## Source and authority

Use one upstream compiler for a typed async body and a synchronous pure
function. Scripts can be simple expressions that use no explicit annotation
if inference suffices. Project files end in `.ts`. A new definition carries
`typescript`. Type failures return a source location without private values
and cannot be retried in an untyped mode. Rust commands are unchanged.

Compilation belongs inside the confined process. The existing broker
still owns all namespace reads and budgets. Type declarations describe
the actual calls. Validate runtime input, output and module edges even
when types check. Pure computations receive only data and their explicit
imports. Do not add a shell, an app host or a filesystem module loader.

The compiler and execution engine can change independently. Where the
native TypeScript interpreter cannot preserve an existing execution
constraint, use the upstream compiler's checked output in the current
confined engine. Never submit raw input to a second evaluator on error.

## Publication

The unit of change is the whole command book. Take the existing writer
lock and check the same generation and source bytes before committing.
Examine both the current library and undo snapshot, including source,
copies and pins. Preserve named links and locally admitted Rust builds.
Keep immutable original bytes outside the candidate. Reject ambiguous
input, unknown formats and invalid or oversized data.

Derive candidates in memory. Validate every retained definition and
binding. Compare independently evaluated examples and require the same
outcomes, including output types. For an incompatible function, stop and
leave the old book usable by its original version. Show an actionable
diagnostic. Never partially convert, delete history, silently substitute
defaults or overwrite a conflicting backup.

Publish a validated candidate atomically with a new generation. A retry
after interruption must distinguish an already published candidate from
an uncommitted backup. Reopening a migrated book is idempotent. Undo
selects a checked TypeScript revision. Original bytes are recovery data
for a deliberate rollback to the previous build. They never become an
additional script mode in the new runtime.
