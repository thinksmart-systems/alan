## ADDED Requirements

### Requirement: Confined native TypeScript evaluation
Alan SHALL check and execute scripts in the upstream nshs native VM
without a JavaScript fallback. Each invocation SHALL retain the caller's
limits and expose only the capabilities of the selected execution path.

#### Scenario: A pure function is reused
- **WHEN** a user saves a typed computation from a project file
- **THEN** it operates on explicit values without access to the namespace
- **AND** mutable script state is fresh on every evaluation

#### Scenario: An async script fails to type-check
- **WHEN** a script contains an invalid call after a valid read
- **THEN** the worker reports the source error before making any request

#### Scenario: Terminate a busy script
- **WHEN** a caller cancels or the worker exceeds its budget
- **THEN** the host stops the invocation and no alternate engine starts

## MODIFIED Requirements

### Requirement: Built-in `codemode` tool executes read-only TypeScript over `aP` in a confined worker subprocess
When `codemode` is enabled, Alan SHALL expose a read-only `codemode` Tool
(`ToolCapability::Read`) that checks and runs async TypeScript in an ephemeral,
zero-authority native nshs worker subprocess (interpreter-only).
Each invocation SHALL start a fresh, hardened runtime exposing only the
read-only `alan` API (`alan.ns.{cwd,stat,list,read,readJson,glob,grep}` and
`alan.log`), with zero ambient FS, network, env, or secret access.

#### Scenario: Multi-tree `aP` exploration completes in one `codemode` turn
- **WHEN** an Agent submits a `codemode` script that uses `Promise.all` over `alan.ns.list` and `alan.ns.readJson` to inspect `/mnt/catalog` and authorized `/mnt/*` trees and returns a compact summary object
- **THEN** the Host broker resolves the requests concurrently over the Process's `InProcessTransport` and returns the bounded summary in one Tool result
- **AND** raw intermediate file contents never enter the Tape

#### Scenario: Worker has no ambient filesystem, network, or secret access
- **WHEN** a `codemode` script attempts to read raw Host OS paths directly, open a network socket, invoke `fetch`, or read Host environment variables
- **THEN** the script fails without accessing any Host file, network endpoint, or credential outside the Host `aP` broker

#### Scenario: Fresh runtime prevents cross-invocation state leakage
- **WHEN** a first `codemode` invocation sets a property on `globalThis` and a second `codemode` invocation attempts to read it
- **THEN** the second invocation runs in a fresh native VM and does not observe state from the first invocation

### Requirement: Narrowing-only resource, budget, and cancellation limits bound every execution
Alan SHALL enforce hard ceilings on every `codemode` run: memory, stack,
CPU/wall timeout, total `aP` calls, concurrency, cumulative read bytes, output
size, and `task_budget` admission. Per-call parameters (`timeout_ms`,
`max_output_bytes`) MAY only narrow—never widen—Host ceilings. On limit breach
or `CancellationToken` firing, the Host SHALL terminate and reap the worker
immediately and return a structured error without holding async locks.

#### Scenario: The caller narrows the stack budget
- **WHEN** a checked function needs 80 nested bodies and the Host grants 64 KiB
- **THEN** the worker refuses the computation at 1 KiB per active or suspended guest body
- **AND** granting 128 KiB allows the same bounded function to finish
- **AND** each return or exception releases the corresponding charge

#### Scenario: Infinite loop terminates deterministically with `CODEMODE_TIMEOUT`
- **WHEN** a `codemode` script executes `while (true) {}` with `timeout_ms: 1000`
- **THEN** execution halts within the bounded timeout, the worker subprocess is terminated and reaped, and the tool returns `success: false` with `error_code: "CODEMODE_TIMEOUT"`

#### Scenario: Memory bomb hits `CODEMODE_MEMORY_LIMIT` without affecting the Host
- **WHEN** a `codemode` script allocates memory beyond the worker heap ceiling
- **THEN** the worker aborts the script with `error_code: "CODEMODE_MEMORY_LIMIT"` while the parent Alan Host process remains healthy

#### Scenario: Excessive `aP` fan-out or read volume stops fail-closed
- **WHEN** a `codemode` script attempts more `aP` calls than the per-script call cap or reads beyond the cumulative byte cap
- **THEN** the Host broker rejects subsequent requests with `CODEMODE_CALL_LIMIT` or `CODEMODE_READ_LIMIT` and returns a bounded structured failure

#### Scenario: Cancellation kills the worker promptly
- **WHEN** the user cancels an active turn while a `codemode` script is awaiting `aP` reads or executing TypeScript
- **THEN** the Host broker cancels in-flight reads, terminates the worker subprocess promptly, and returns `CODEMODE_CANCELLED`
